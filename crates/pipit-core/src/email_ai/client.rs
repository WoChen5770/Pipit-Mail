use super::{
    config::{is_loopback, valid_model_id, TargetLanguage, TranslationService},
    privacy,
    store::PreparedRoute,
};
use crate::i18n;
use crate::{secrets::Secret, CoreError, Result};
use futures_util::{stream, StreamExt};
use reqwest::{
    header::{HeaderValue, AUTHORIZATION, USER_AGENT},
    redirect::Policy,
    Client, RequestBuilder, StatusCode,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;
use zeroize::Zeroizing;

pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
pub(super) const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const PIPIT_USER_AGENT: &str = concat!("PipitMail/", env!("CARGO_PKG_VERSION"));

#[derive(Clone)]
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

#[derive(Deserialize)]
struct ModelList {
    data: Vec<ListedModel>,
}

#[derive(Deserialize)]
struct ListedModel {
    id: String,
}

#[derive(Serialize)]
struct AzureText<'a> {
    #[serde(rename = "Text")]
    text: &'a str,
}

#[derive(Serialize)]
struct DeepLRequest<'a> {
    text: &'a [&'a str],
    target_lang: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag_handling: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ignore_tags: Option<&'static str>,
}

#[derive(Deserialize)]
struct TranslationResponse {
    translations: Vec<TranslatedText>,
}

#[derive(Deserialize)]
struct TranslatedText {
    text: String,
}

#[derive(Deserialize)]
struct YandexResponse {
    code: u16,
    text: Vec<String>,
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
        let error = |_| {
            CoreError::Internal(
                i18n::pick("无法初始化模型连接", "Could not start the model connection").into(),
            )
        };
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
        model: &PreparedRoute,
        instruction: &str,
        input: &(impl Serialize + ?Sized),
        privacy: &mut privacy::Context<'_>,
    ) -> Result<String> {
        let mut input = serde_json::to_value(input).map_err(|_| {
            CoreError::Internal(
                i18n::pick("无法准备邮件文本", "Could not prepare the message text").into(),
            )
        })?;
        privacy.final_json(&mut input)?;
        let content = serde_json::to_string(&input).map_err(|_| invalid_response())?;
        let instruction = privacy.final_text(instruction)?;
        let body = ChatRequest {
            model: &model.model,
            stream: false,
            messages: [
                ChatMessage {
                    role: "system",
                    content: &instruction,
                },
                ChatMessage {
                    role: "user",
                    content: &content,
                },
            ],
        };
        let request =
            model_authorization(self.post(&model.endpoint).json(&body), model.key.as_ref())?;
        let bytes = self.send(request, model.service).await?;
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
                i18n::pick("模型结果被长度限制截断，请调整模型设置后重试", "The model hit its length limit and truncated the response. Adjust the model settings and try again.").into(),
            ));
        }
        if choice
            .finish_reason
            .as_deref()
            .is_some_and(|reason| !reason.eq_ignore_ascii_case("stop"))
        {
            return Err(CoreError::Network(
                i18n::pick("模型未返回完整的文本结果，请检查模型设置后重试", "The model did not return a complete text response. Check the model settings and try again.").into(),
            ));
        }
        choice
            .message
            .content
            .map(|content| content.trim().to_owned())
            .filter(|content| !content.is_empty())
            .ok_or_else(invalid_response)
    }

    pub async fn list_models(&self, endpoint: &Url, key: Option<&Secret>) -> Result<Vec<String>> {
        let request = model_authorization(self.http_client(endpoint).get(endpoint.clone()), key)?;
        let bytes = self
            .send(request, TranslationService::AiModel)
            .await
            .map_err(|error| match error {
                CoreError::InvalidInput(_) => CoreError::InvalidInput(
                    i18n::pick("模型服务无法提供模型列表，请检查接口地址和服务商支持情况", "The service could not list models. Check the endpoint and whether the provider supports listing models.").into(),
                ),
                other => other,
            })?;
        let list: ModelList = serde_json::from_slice(&bytes).map_err(|_| {
            CoreError::Network(
                i18n::pick(
                    "模型服务未返回有效的模型列表，请重试",
                    "The service returned an invalid model list. Try again.",
                )
                .into(),
            )
        })?;
        let mut ids: Vec<_> = list
            .data
            .into_iter()
            .filter_map(|entry| {
                let id = entry.id.trim();
                valid_model_id(id).then(|| id.to_owned())
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    pub async fn translate_batch(
        &self,
        route: &PreparedRoute,
        pieces: &[&str],
        privacy: &mut privacy::Context<'_>,
    ) -> Result<Vec<String>> {
        let protected = privacy.final_fragments(pieces)?;
        let pieces: Vec<_> = protected.iter().map(String::as_str).collect();
        let pieces = pieces.as_slice();
        let service = route.service;
        let markup = privacy.settings.enabled
            && matches!(
                service,
                TranslationService::Azure | TranslationService::DeepL
            )
            && pieces
                .iter()
                .any(|piece| !privacy::placeholders(piece).is_empty());
        let wrapped: Vec<_> = pieces
            .iter()
            .map(|piece| {
                if markup {
                    wrap_placeholders(piece, service)
                } else {
                    (*piece).to_owned()
                }
            })
            .collect();
        let wire: Vec<_> = wrapped.iter().map(String::as_str).collect();
        let mut translations = match service {
            TranslationService::Microsoft => {
                let mut endpoint = route.endpoint.clone();
                endpoint.query_pairs_mut().extend_pairs([
                    ("isEnterpriseClient", "false"),
                    ("to", microsoft_target_language(route.language)),
                    ("textType", "plain"),
                ]);
                // The browser service requires the caller to identify its client.
                let request = self
                    .post(&endpoint)
                    .header(USER_AGENT, PIPIT_USER_AGENT)
                    .json(pieces);
                let bytes = self.send(request, service).await?;
                microsoft_translations(&bytes, service)?
            }
            TranslationService::Yandex => self.translate_yandex(route, pieces).await?,
            TranslationService::Azure => {
                let body: Vec<_> = wire.iter().map(|text| AzureText { text }).collect();
                let mut endpoint = route.endpoint.clone();
                endpoint.query_pairs_mut().extend_pairs([
                    ("api-version", "3.0"),
                    ("to", microsoft_target_language(route.language)),
                    ("textType", if markup { "html" } else { "plain" }),
                ]);
                let mut request = self
                    .post(&endpoint)
                    .header(
                        "Ocp-Apim-Subscription-Key",
                        credential_header(translation_key(route)?, service)?,
                    )
                    .json(&body);
                if !route.region.is_empty() {
                    request = request.header("Ocp-Apim-Subscription-Region", &route.region);
                }
                let bytes = self.send(request, service).await?;
                microsoft_translations(&bytes, service)?
            }
            TranslationService::DeepL => {
                let target = match route.language {
                    TargetLanguage::SimplifiedChinese => "ZH-HANS",
                    TargetLanguage::TraditionalChinese => "ZH-HANT",
                    TargetLanguage::English => "EN-US",
                    TargetLanguage::Japanese => "JA",
                    TargetLanguage::Korean => "KO",
                    TargetLanguage::French => "FR",
                    TargetLanguage::German => "DE",
                    TargetLanguage::Spanish => "ES",
                };
                let authorization =
                    Zeroizing::new(format!("DeepL-Auth-Key {}", translation_key(route)?));
                let request = self
                    .post(&route.endpoint)
                    .header(AUTHORIZATION, credential_header(&authorization, service)?)
                    .json(&DeepLRequest {
                        text: &wire,
                        target_lang: target,
                        tag_handling: markup.then_some("xml"),
                        ignore_tags: markup.then_some("pipit-privacy"),
                    });
                let bytes = self.send(request, service).await?;
                let response: TranslationResponse =
                    serde_json::from_slice(&bytes).map_err(|_| incomplete_translation(service))?;
                response
                    .translations
                    .into_iter()
                    .map(|result| result.text)
                    .collect()
            }
            TranslationService::AiModel => unreachable!("dedicated translator request"),
        };
        if markup {
            for text in &mut translations {
                *text = unwrap_placeholders(text, service);
            }
        }
        if translations.len() != pieces.len()
            || translations.iter().any(|text| text.trim().is_empty())
            || (privacy.settings.enabled
                && pieces
                    .iter()
                    .zip(&translations)
                    .any(|(source, text)| !privacy::validate_translation(source, text)))
        {
            return Err(incomplete_translation(service));
        }
        Ok(translations)
    }

    async fn translate_yandex(
        &self,
        route: &PreparedRoute,
        pieces: &[&str],
    ) -> Result<Vec<String>> {
        use zhconv::Variant;

        let variant = match route.language {
            TargetLanguage::SimplifiedChinese => Some(Variant::ZhHans),
            TargetLanguage::TraditionalChinese => Some(Variant::ZhHant),
            _ => None,
        };
        let target = if variant.is_some() {
            "zh"
        } else {
            microsoft_target_language(route.language)
        };
        // Yandex detects one source language per request. Local estimates only
        // partition the batch, leaving the provider to detect each group's source.
        let mut groups: HashMap<_, Vec<_>> = HashMap::new();
        for (index, &piece) in pieces.iter().enumerate() {
            groups
                .entry(whatlang::detect_lang(piece))
                .or_default()
                .push((index, piece.to_owned()));
        }
        let mut requests = stream::iter(groups.into_values())
            .map(|group| async move {
                let translations = self.translate_yandex_group(route, target, &group).await?;
                Ok::<_, CoreError>(group.into_iter().map(|(index, _)| index).zip(translations))
            })
            .buffer_unordered(2);
        let mut ordered = vec![String::new(); pieces.len()];
        while let Some(result) = requests.next().await {
            for (index, text) in result? {
                ordered[index] = match variant {
                    Some(variant) => zhconv::zhconv(&text, variant),
                    None => text,
                };
            }
        }
        Ok(ordered)
    }

    async fn translate_yandex_group(
        &self,
        route: &PreparedRoute,
        target: &str,
        group: &[(usize, String)],
    ) -> Result<Vec<String>> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "系统时间无效，请调整后重试",
                    "The system time is invalid. Correct it and try again.",
                )
                .into(),
            )
        })?;
        let id = format!(
            "{:x}{:05x}-0-0",
            now.as_millis(),
            rand::random_range(0..0x10_0000u32)
        );
        let mut endpoint = route.endpoint.clone();
        endpoint.query_pairs_mut().extend_pairs([
            ("translateMode", "auto"),
            ("id", &id),
            ("srv", "android"),
            ("lang", target),
            ("format", "plain"),
        ]);
        let form: Vec<_> = group
            .iter()
            .map(|(_, text)| ("text", text.as_str()))
            .collect();
        let request = self
            .post(&endpoint)
            .header(USER_AGENT, PIPIT_USER_AGENT)
            .form(&form);
        let bytes = self.send(request, route.service).await?;
        let response: YandexResponse =
            serde_json::from_slice(&bytes).map_err(|_| incomplete_translation(route.service))?;
        if response.code != 200 || response.text.len() != group.len() {
            return Err(incomplete_translation(route.service));
        }
        Ok(response.text)
    }

    fn post(&self, endpoint: &Url) -> RequestBuilder {
        self.http_client(endpoint).post(endpoint.clone())
    }

    fn http_client(&self, endpoint: &Url) -> &Client {
        if is_loopback(endpoint) {
            &self.loopback
        } else {
            &self.remote
        }
    }

    async fn send(&self, request: RequestBuilder, service: TranslationService) -> Result<Vec<u8>> {
        let label = service.display_label();
        tokio::time::timeout(self.timeout, async {
            let mut response = request
                .send()
                .await
                .map_err(|error| network_error(error, service))?;
            match response.status() {
                status if status.is_redirection() => {
                    return Err(CoreError::Network(i18n::format!(
                        "{label}接口返回了重定向，请填写最终接口地址后重试", "The {label} endpoint redirected the request. Enter the final URL and try again."
                    )))
                }
                StatusCode::FORBIDDEN if service == TranslationService::Azure => {
                    return Err(CoreError::Authentication(
                        i18n::pick("Azure Translator 拒绝请求，请检查 API Key、资源区域和剩余额度", "Azure Translator rejected the request. Check the API key, resource region and available quota.").into(),
                    ))
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                    if service.builtin_endpoint().is_some() =>
                {
                    return Err(CoreError::Network(i18n::format!(
                        "{label}拒绝了请求，请稍后重试或在设置中切换翻译服务", "{label} rejected the request. Try again later or choose another translation service in Settings."
                    )))
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(CoreError::Authentication(i18n::format!(
                        "{label}服务拒绝了凭据，请检查 API Key 和使用权限", "{label} rejected the credentials. Check the API key and permissions."
                    )))
                }
                StatusCode::TOO_MANY_REQUESTS => {
                    if service == TranslationService::AiModel
                        && model_quota_exhausted(&mut response).await
                    {
                        return Err(model_quota_error());
                    }
                    return Err(CoreError::Network(i18n::format!(
                        "{label}服务请求过于频繁或额度不足，请稍后重试", "{label} has reached its request or quota limit. Try again later."
                    )));
                }
                status
                    if service == TranslationService::AiModel
                        && matches!(status.as_u16(), 402 | 456) =>
                {
                    return Err(model_quota_error());
                }
                status if service == TranslationService::DeepL && status.as_u16() == 456 => {
                    return Err(CoreError::InvalidInput(
                        i18n::pick("DeepL 翻译额度已用完，请检查账户用量", "DeepL has reached its translation limit. Check your account usage.").into(),
                    ))
                }
                StatusCode::BAD_REQUEST
                | StatusCode::NOT_FOUND
                | StatusCode::UNPROCESSABLE_ENTITY => {
                    let message = if service == TranslationService::AiModel {
                        i18n::pick("模型 ID、接口地址或请求内容不被服务支持，请检查模型设置", "The service does not support this model ID, endpoint or request. Check the model settings.").into()
                    } else if service.builtin_endpoint().is_some() {
                        i18n::format!("{label}不支持此请求，请检查目标语言或切换翻译服务", "{label} does not support this request. Check the target language or choose another translation service.")
                    } else {
                        i18n::format!("{label}不支持此请求，请检查接口地址、地区和目标语言", "{label} does not support this request. Check the endpoint, region and target language.")
                    };
                    return Err(CoreError::InvalidInput(message));
                }
                status if !status.is_success() => {
                    return Err(CoreError::Network(i18n::format!(
                        "{label}服务暂时无法完成请求，请稍后重试", "{label} could not complete the request. Try again later."
                    )))
                }
                _ => {}
            }
            if response
                .content_length()
                .is_some_and(|length| length > self.response_limit as u64)
            {
                return Err(oversized_error(service));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|error| network_error(error, service))?
            {
                if chunk.len() > self.response_limit.saturating_sub(bytes.len()) {
                    return Err(oversized_error(service));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| timeout_error(service))?
    }
}

fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn wrap_placeholders(text: &str, service: TranslationService) -> String {
    let mut output = String::new();
    let mut offset = 0;
    for (range, _) in privacy::placeholders(text) {
        output.push_str(&escape_markup(&text[offset..range.start]));
        let (open, close) = if service == TranslationService::Azure {
            ("<span class=\"notranslate\">", "</span>")
        } else {
            ("<pipit-privacy>", "</pipit-privacy>")
        };
        output.push_str(open);
        output.push_str(&text[range.clone()]);
        output.push_str(close);
        offset = range.end;
    }
    output.push_str(&escape_markup(&text[offset..]));
    output
}

fn unwrap_placeholders(text: &str, service: TranslationService) -> String {
    let output = if service == TranslationService::Azure {
        static SPAN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r#"(?i)<span\s+class=["']notranslate["']\s*>\s*(⟦[^<>]+⟧)\s*</span>"#)
                .expect("privacy translation span")
        });
        SPAN.replace_all(text, "$1").into_owned()
    } else {
        text.replace("<pipit-privacy>", "")
            .replace("</pipit-privacy>", "")
    };
    output
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn model_quota_error() -> CoreError {
    CoreError::InvalidInput(
        i18n::pick(
            "模型服务额度已用完，请检查余额或配额后重试",
            "The model service has reached its quota. Check your balance or quota and try again.",
        )
        .into(),
    )
}

async fn model_quota_exhausted(response: &mut reqwest::Response) -> bool {
    const ERROR_LIMIT: usize = 16 * 1024;
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if chunk.len() > ERROR_LIMIT - bytes.len() {
            return false;
        }
        bytes.extend_from_slice(&chunk);
    }
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    ["code", "type"].into_iter().any(|field| {
        matches!(
            payload
                .get("error")
                .and_then(|error| error.get(field))
                .and_then(|value| value.as_str()),
            Some(
                "insufficient_quota"
                    | "quota_exceeded"
                    | "billing_hard_limit_reached"
                    | "credits_exhausted"
            )
        )
    })
}

fn microsoft_target_language(language: TargetLanguage) -> &'static str {
    match language {
        TargetLanguage::SimplifiedChinese => "zh-Hans",
        TargetLanguage::TraditionalChinese => "zh-Hant",
        TargetLanguage::English => "en",
        TargetLanguage::Japanese => "ja",
        TargetLanguage::Korean => "ko",
        TargetLanguage::French => "fr",
        TargetLanguage::German => "de",
        TargetLanguage::Spanish => "es",
    }
}

fn microsoft_translations(bytes: &[u8], service: TranslationService) -> Result<Vec<String>> {
    let rows: Vec<TranslationResponse> =
        serde_json::from_slice(bytes).map_err(|_| incomplete_translation(service))?;
    rows.into_iter()
        .map(|row| {
            let [result]: [TranslatedText; 1] = row
                .translations
                .try_into()
                .map_err(|_| incomplete_translation(service))?;
            Ok(result.text)
        })
        .collect()
}

fn translation_key(route: &PreparedRoute) -> Result<&str> {
    route
        .key
        .as_ref()
        .map(|secret| secret.expose())
        .ok_or_else(|| {
            CoreError::Authentication(
                i18n::pick(
                    "请先保存所选翻译服务的 API Key",
                    "Save the API key for the selected translation service first",
                )
                .into(),
            )
        })
}

pub(super) fn incomplete_translation(service: TranslationService) -> CoreError {
    CoreError::Network(i18n::format!(
        "{} 未返回完整的分段译文，请重试",
        "{} did not return a complete translation. Try again.",
        service.display_label()
    ))
}

fn credential_header(value: &str, service: TranslationService) -> Result<HeaderValue> {
    let mut header = HeaderValue::from_str(value).map_err(|_| {
        CoreError::Authentication(i18n::format!(
            "{} API Key 格式无效，请重新保存密钥",
            "The {} API key format is invalid. Save the key again.",
            service.display_label()
        ))
    })?;
    header.set_sensitive(true);
    Ok(header)
}

fn model_authorization(request: RequestBuilder, key: Option<&Secret>) -> Result<RequestBuilder> {
    match key {
        Some(key) => {
            let value = Zeroizing::new(format!("Bearer {}", key.expose()));
            Ok(request.header(
                AUTHORIZATION,
                credential_header(&value, TranslationService::AiModel)?,
            ))
        }
        None => Ok(request),
    }
}

fn network_error(error: reqwest::Error, service: TranslationService) -> CoreError {
    if error.is_timeout() {
        timeout_error(service)
    } else {
        CoreError::Network(i18n::format!(
            "无法连接{}服务，请检查接口地址、网络和服务状态后重试", "Could not connect to {}. Check the endpoint, network and service status, then try again.",
            service.display_label()
        ))
    }
}
fn timeout_error(service: TranslationService) -> CoreError {
    CoreError::Network(i18n::format!(
        "{}请求超时，请稍后重试",
        "The {} request timed out. Try again later.",
        service.display_label()
    ))
}
fn oversized_error(service: TranslationService) -> CoreError {
    CoreError::Network(i18n::format!(
        "{}响应超出 1 MiB 限制，请检查服务设置后重试",
        "The {} response exceeded 1 MiB. Check the service settings and try again.",
        service.display_label()
    ))
}
fn invalid_response() -> CoreError {
    CoreError::Network(i18n::pick("模型服务未返回可用的 Chat Completions 文本，请检查接口和模型设置", "The model service returned no usable Chat Completions text. Check the endpoint and model settings.").into())
}
