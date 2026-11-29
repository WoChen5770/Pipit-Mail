use super::{config::is_loopback, store::PreparedModel};
use crate::{CoreError, Result};
use reqwest::{
    header::{HeaderValue, AUTHORIZATION},
    redirect::Policy,
    Client, StatusCode,
};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use zeroize::Zeroizing;

pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
pub(super) const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

pub(super) struct ChatClient {
    remote: Client,
    loopback: Client,
    timeout: Duration,
    response_limit: usize,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: [ChatMessage<'a>; 2],
    stream: bool,
}
#[derive(Serialize)]
struct ChatMessage<'a> {
    role: &'static str,
    content: &'a str,
}
#[derive(Deserialize)]
struct Completion {
    choices: Vec<serde_json::Value>,
}
#[derive(Deserialize)]
struct Choice {
    message: CompletionMessage,
    finish_reason: Option<String>,
}
#[derive(Deserialize)]
struct CompletionMessage {
    content: Option<String>,
}

impl ChatClient {
    pub fn new(timeout: Duration, response_limit: usize) -> Result<Self> {
        let build = || {
            Client::builder()
                .redirect(Policy::none())
                .retry(reqwest::retry::never())
                .timeout(timeout)
                .connect_timeout(Duration::from_secs(10))
        };
        let error = |_| CoreError::Internal("无法初始化模型连接".into());
        let remote = build().https_only(true).build().map_err(error)?;
        // Resolve localhost ourselves and bypass all system/environment proxy settings.
        let loopback = build()
            .no_proxy()
            .resolve_to_addrs(
                "localhost",
                &[
                    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
                    SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0),
                ],
            )
            .build()
            .map_err(error)?;
        Ok(Self {
            remote,
            loopback,
            timeout,
            response_limit,
        })
    }

    pub async fn complete(
        &self,
        model: &PreparedModel,
        instruction: &str,
        input: &(impl Serialize + ?Sized),
    ) -> Result<String> {
        let client = if is_loopback(&model.endpoint) {
            &self.loopback
        } else {
            &self.remote
        };
        let content = serde_json::to_string(input)
            .map_err(|_| CoreError::Internal("无法准备邮件文本".into()))?;
        let body = ChatRequest {
            model: &model.model,
            stream: false,
            messages: [
                ChatMessage {
                    role: "system",
                    content: instruction,
                },
                ChatMessage {
                    role: "user",
                    content: &content,
                },
            ],
        };
        let mut request = client.post(model.endpoint.clone()).json(&body);
        if let Some(key) = &model.key {
            let value = Zeroizing::new(format!("Bearer {}", key.expose()));
            let mut header = HeaderValue::from_str(&value).map_err(|_| {
                CoreError::Authentication("模型 API Key 格式无效，请重新保存密钥".into())
            })?;
            header.set_sensitive(true);
            request = request.header(AUTHORIZATION, header);
        }
        tokio::time::timeout(self.timeout, async {
            let mut response = request.send().await.map_err(network_error)?;
            match response.status() {
                status if status.is_redirection() => {
                    return Err(CoreError::Network(
                        "模型接口返回了重定向，请填写最终接口地址后重试".into(),
                    ))
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(CoreError::Authentication(
                        "模型服务拒绝了凭据，请检查 API Key 和使用权限".into(),
                    ))
                }
                StatusCode::TOO_MANY_REQUESTS => {
                    return Err(CoreError::Network(
                        "模型服务请求过于频繁或额度不足，请稍后重试".into(),
                    ))
                }
                StatusCode::BAD_REQUEST
                | StatusCode::NOT_FOUND
                | StatusCode::UNPROCESSABLE_ENTITY => {
                    return Err(CoreError::InvalidInput(
                        "模型 ID、接口地址或请求内容不被服务支持，请检查模型设置".into(),
                    ))
                }
                status if !status.is_success() => {
                    return Err(CoreError::Network(
                        "模型服务暂时无法完成请求，请稍后重试".into(),
                    ))
                }
                _ => {}
            }
            if response
                .content_length()
                .is_some_and(|length| length > self.response_limit as u64)
            {
                return Err(oversized_error());
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(network_error)? {
                if chunk.len() > self.response_limit.saturating_sub(bytes.len()) {
                    return Err(oversized_error());
                }
                bytes.extend_from_slice(&chunk);
            }
            let completion: Completion =
                serde_json::from_slice(&bytes).map_err(|_| invalid_response())?;
            let first = completion
                .choices
                .into_iter()
                .next()
                .ok_or_else(invalid_response)?;
            let choice: Choice = serde_json::from_value(first).map_err(|_| invalid_response())?;
            if choice.finish_reason.as_deref() == Some("length") {
                return Err(CoreError::Network(
                    "模型结果被长度限制截断，请调整模型设置后重试".into(),
                ));
            }
            if choice
                .finish_reason
                .as_deref()
                .is_some_and(|reason| reason != "stop")
            {
                return Err(CoreError::Network(
                    "模型未返回完整的文本结果，请检查模型设置后重试".into(),
                ));
            }
            choice
                .message
                .content
                .map(|content| content.trim().to_owned())
                .filter(|content| !content.is_empty())
                .ok_or_else(invalid_response)
        })
        .await
        .map_err(|_| timeout_error())?
    }
}

fn network_error(error: reqwest::Error) -> CoreError {
    if error.is_timeout() {
        timeout_error()
    } else {
        CoreError::Network("无法连接模型服务，请检查接口地址、网络和服务状态后重试".into())
    }
}
fn timeout_error() -> CoreError {
    CoreError::Network("模型请求超时，请稍后重试".into())
}
fn oversized_error() -> CoreError {
    CoreError::Network("模型响应超出 1 MiB 限制，请调整模型设置后重试".into())
}
fn invalid_response() -> CoreError {
    CoreError::Network("模型服务未返回可用的 Chat Completions 文本，请检查接口和模型设置".into())
}
