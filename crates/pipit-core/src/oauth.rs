use crate::i18n;
use crate::{
    config::DEFAULT_GMAIL_CLIENT_ID, provider::ProviderDialect, secrets::Secret, CoreError, Result,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use url::Url;
use uuid::Uuid;

pub(crate) struct OAuthClient {
    http: reqwest::Client,
}

struct Provider {
    authorize: &'static str,
    token: &'static str,
    scope: &'static str,
}

impl Provider {
    fn for_dialect(dialect: ProviderDialect) -> Result<Self> {
        match dialect {
            ProviderDialect::Gmail => Ok(Self {
                authorize: "https://accounts.google.com/o/oauth2/v2/auth",
                token: "https://oauth2.googleapis.com/token",
                scope: "https://mail.google.com/ openid profile",
            }),
            ProviderDialect::Outlook => Ok(Self {
                authorize: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
                token: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
                scope: "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access",
            }),
            _ => Err(CoreError::InvalidInput(i18n::pick("此服务商不支持 OAuth 登录", "This provider does not support OAuth sign-in").into())),
        }
    }
}

// This record is serialized only into the OS credential store.
#[derive(Deserialize, Serialize)]
pub(crate) struct OAuthCredential {
    pub access_token: String,
    refresh_token: String,
    expires_at: i64,
    pub client_id: String,
    pub client_secret: Option<String>,
}

impl OAuthCredential {
    pub fn needs_refresh(&self) -> bool {
        self.expires_at <= chrono::Utc::now().timestamp() + 120
    }
}

impl Drop for OAuthCredential {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.access_token.zeroize();
        self.refresh_token.zeroize();
        self.client_secret.zeroize();
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    error: Option<String>,
}

impl OAuthClient {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .https_only(true)
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法初始化 OAuth 网络客户端",
                        "Could not initialize the OAuth client",
                    )
                    .into(),
                )
            })?;
        Ok(Self { http })
    }

    pub async fn authorize(
        &self,
        dialect: ProviderDialect,
        username: &str,
        client_id: &str,
        client_secret: Option<Secret>,
        open_browser: impl FnOnce(&str) -> Result<()>,
    ) -> Result<OAuthCredential> {
        let provider = Provider::for_dialect(dialect)?;
        let client_id = client_id.trim();
        if client_id.is_empty() || client_id.chars().any(char::is_whitespace) {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请在设置中填写有效的桌面应用 Client ID",
                    "Enter a valid desktop app Client ID in Settings",
                )
                .into(),
            ));
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法打开本地 OAuth 回调端口",
                        "Could not open the local OAuth callback port",
                    )
                    .into(),
                )
            })?;
        let port = listener.local_addr()?.port();
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let verifier = Secret::new(format!(
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        ));
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.expose().as_bytes()));
        let state = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut authorization = Url::parse(provider.authorize).map_err(|_| {
            CoreError::Internal(
                i18n::pick("OAuth 授权地址无效", "Invalid OAuth authorization URL").into(),
            )
        })?;
        authorization.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", &redirect),
            ("scope", provider.scope),
            ("state", &state),
            ("login_hint", username),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        if dialect == ProviderDialect::Gmail {
            authorization
                .query_pairs_mut()
                .append_pair("access_type", "offline")
                .append_pair("prompt", "consent");
        } else {
            authorization
                .query_pairs_mut()
                .append_pair("prompt", "select_account");
        }
        open_browser(authorization.as_str())?;
        let code = tokio::time::timeout(
            Duration::from_secs(180),
            wait_for_callback(listener, port, &state),
        )
        .await
        .map_err(|_| {
            CoreError::Authentication(
                i18n::pick(
                    "授权超时，请重新打开浏览器登录",
                    "Authorization timed out. Open your browser to sign in again.",
                )
                .into(),
            )
        })??;
        let mut form = vec![
            ("client_id", client_id),
            ("grant_type", "authorization_code"),
            ("code", code.expose()),
            ("redirect_uri", &redirect),
            ("code_verifier", verifier.expose()),
        ];
        if let Some(secret) = client_secret_for(
            dialect,
            client_id,
            client_secret.as_ref().map(Secret::expose),
        ) {
            form.push(("client_secret", secret));
        }
        let tokens = self.exchange(&provider, &form, false).await?;
        let (access_token, expires_at) = access_token(&tokens)?;
        let refresh_token = tokens
            .refresh_token
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                CoreError::Authentication(i18n::pick("OAuth 未返回刷新令牌，请撤销旧授权后重新授权", "OAuth returned no refresh token. Revoke the previous grant and authorize again.").into())
            })?;
        Ok(OAuthCredential {
            access_token,
            refresh_token,
            expires_at,
            client_id: client_id.into(),
            client_secret: client_secret.map(|secret| secret.expose().into()),
        })
    }

    pub async fn refresh(
        &self,
        dialect: ProviderDialect,
        credential: &mut OAuthCredential,
    ) -> Result<()> {
        let provider = Provider::for_dialect(dialect)?;
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("client_id", &credential.client_id),
            ("refresh_token", &credential.refresh_token),
        ];
        if let Some(secret) = client_secret_for(
            dialect,
            &credential.client_id,
            credential.client_secret.as_deref(),
        ) {
            form.push(("client_secret", secret));
        }
        let response = self.exchange(&provider, &form, true).await?;
        let (access_token, expires_at) = access_token(&response)?;
        use zeroize::Zeroize;
        credential.access_token.zeroize();
        credential.access_token = access_token;
        credential.expires_at = expires_at;
        if let Some(refresh) = response.refresh_token.filter(|token| !token.is_empty()) {
            credential.refresh_token.zeroize();
            credential.refresh_token = refresh;
        }
        Ok(())
    }

    async fn exchange(
        &self,
        provider: &Provider,
        form: &[(&str, &str)],
        refreshing: bool,
    ) -> Result<TokenResponse> {
        let response = self
            .http
            .post(provider.token)
            .form(form)
            .send()
            .await
            .map_err(|_| {
                CoreError::Network(
                    i18n::pick(
                        "无法连接 OAuth 令牌服务，请检查网络",
                        "Could not reach the OAuth token service. Check the network.",
                    )
                    .into(),
                )
            })?;
        let status = response.status();
        if status.is_server_error() || matches!(status.as_u16(), 408 | 429) {
            return Err(token_service_unavailable());
        }
        let tokens: TokenResponse = response.json().await.map_err(|_| {
            CoreError::Network(
                i18n::pick(
                    "OAuth 服务返回了无效的响应，请稍后重试",
                    "The OAuth service returned an invalid response. Try again later.",
                )
                .into(),
            )
        })?;
        if tokens.error.is_some() || !status.is_success() {
            return Err(token_response_error(tokens.error.as_deref(), refreshing));
        }
        Ok(tokens)
    }
}

fn token_response_error(code: Option<&str>, refreshing: bool) -> CoreError {
    match code {
        Some("temporarily_unavailable" | "server_error") => token_service_unavailable(),
        Some("invalid_grant" | "interaction_required" | "consent_required" | "login_required")
            if refreshing =>
        {
            CoreError::ReauthorizationRequired(i18n::pick("服务商要求重新授权，请在浏览器中登录此邮箱", "The provider requires reauthorization. Sign in to this mailbox in your browser.").into())
        }
        Some("invalid_client" | "unauthorized_client" | "invalid_scope") => {
            CoreError::InvalidInput(i18n::pick("OAuth 应用配置被服务商拒绝，请检查 Client ID 和权限", "The provider rejected the OAuth app configuration. Check the Client ID and permissions.").into())
        }
        _ => CoreError::Authentication(i18n::pick("服务商未签发 OAuth 令牌，请重试", "The provider did not issue an OAuth token. Try again.").into()),
    }
}

fn token_service_unavailable() -> CoreError {
    CoreError::Network(
        i18n::pick(
            "OAuth 服务暂时不可用，请稍后重试",
            "The OAuth service is temporarily unavailable. Try again later.",
        )
        .into(),
    )
}

fn client_secret_for<'a>(
    dialect: ProviderDialect,
    client_id: &str,
    configured: Option<&'a str>,
) -> Option<&'a str> {
    if configured.is_some()
        || dialect != ProviderDialect::Gmail
        || client_id != DEFAULT_GMAIL_CLIENT_ID
    {
        return configured;
    }
    option_env!("PIPIT_GMAIL_CLIENT_SECRET")
        .map(str::trim)
        .filter(|secret| !secret.is_empty())
}

fn access_token(tokens: &TokenResponse) -> Result<(String, i64)> {
    let token = tokens
        .access_token
        .as_deref()
        .filter(|token| !token.is_empty() && !token.chars().any(char::is_control));
    let seconds = tokens.expires_in.filter(|seconds| *seconds > 0);
    match (token, seconds) {
        (Some(token), Some(seconds)) => Ok((
            token.into(),
            chrono::Utc::now().timestamp().saturating_add(seconds),
        )),
        _ => Err(CoreError::Network(
            i18n::pick(
                "OAuth 服务未返回有效的访问令牌，请稍后重试",
                "The OAuth service did not return a valid access token. Try again later.",
            )
            .into(),
        )),
    }
}

async fn wait_for_callback(listener: TcpListener, port: u16, state: &str) -> Result<Secret> {
    loop {
        let (mut socket, _) = listener.accept().await?;
        let request = tokio::time::timeout(
            Duration::from_secs(3),
            read_callback(&mut socket, port, state),
        )
        .await;
        let (status, message, result) = match request {
            Ok(Some(Ok(code))) => (
                "200 OK",
                i18n::pick(
                    "授权已返回 Pipit Mail，可以关闭此页面。",
                    "Authorization was returned to Pipit Mail. You can close this page.",
                ),
                Some(Ok(code)),
            ),
            Ok(Some(Err(error))) => (
                "200 OK",
                i18n::pick(
                    "授权未完成，请返回 Pipit Mail。",
                    "Authorization was not completed. Return to Pipit Mail.",
                ),
                Some(Err(error)),
            ),
            _ => (
                "400 Bad Request",
                i18n::pick(
                    "此请求不是有效的 Pipit Mail OAuth 回调。",
                    "This request is not a valid Pipit Mail OAuth callback.",
                ),
                None,
            ),
        };
        let body =
            format!("<!doctype html><meta charset=utf-8><title>Pipit Mail</title><p>{message}</p>");
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\n\r\n{body}",
            body.len()
        );
        let _ =
            tokio::time::timeout(Duration::from_secs(2), socket.write_all(reply.as_bytes())).await;
        if let Some(result) = result {
            return result;
        }
    }
}

async fn read_callback(
    socket: &mut TcpStream,
    port: u16,
    expected_state: &str,
) -> Option<Result<Secret>> {
    let mut request = Vec::new();
    let mut buffer = [0; 1024];
    loop {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 || request.len() + read > 8192 {
            return None;
        }
        request.extend_from_slice(&buffer[..read]);
        if request.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    parse_callback(std::str::from_utf8(&request).ok()?, port, expected_state)
}

fn parse_callback(request: &str, port: u16, expected_state: &str) -> Option<Result<Secret>> {
    let mut lines = request.split("\r\n");
    let mut request_line = lines.next()?.split_whitespace();
    if request_line.next()? != "GET" {
        return None;
    }
    let target = request_line.next()?;
    if !target.starts_with("/callback?") {
        return None;
    }
    let expected_host = format!("127.0.0.1:{port}");
    if !lines.take_while(|line| !line.is_empty()).any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("host") && value.trim() == expected_host
        })
    }) {
        return None;
    }
    let url = Url::parse(&format!("http://{expected_host}{target}")).ok()?;
    let fields: Vec<_> = url.query_pairs().collect();
    let state: Vec<_> = fields.iter().filter(|(key, _)| key == "state").collect();
    if state.len() != 1 || state[0].1 != expected_state {
        return None;
    }
    if fields.iter().any(|(key, _)| key == "error") {
        return Some(Err(CoreError::Authentication(
            i18n::pick(
                "服务商拒绝了授权，或授权已取消",
                "The provider denied authorization or the request was cancelled",
            )
            .into(),
        )));
    }
    let code: Vec<_> = fields.iter().filter(|(key, _)| key == "code").collect();
    (code.len() == 1 && !code[0].1.is_empty()).then(|| Ok(Secret::new(code[0].1.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_refresh_denials_request_reauthorization() {
        for code in [
            "invalid_grant",
            "interaction_required",
            "consent_required",
            "login_required",
        ] {
            assert!(matches!(
                token_response_error(Some(code), true),
                CoreError::ReauthorizationRequired(_)
            ));
            assert!(matches!(
                token_response_error(Some(code), false),
                CoreError::Authentication(_)
            ));
        }
        for code in ["temporarily_unavailable", "server_error"] {
            assert!(matches!(
                token_response_error(Some(code), true),
                CoreError::Network(_)
            ));
        }
        assert!(matches!(
            token_response_error(Some("invalid_client"), true),
            CoreError::InvalidInput(_)
        ));
        assert!(matches!(
            token_response_error(None, true),
            CoreError::Authentication(_)
        ));
    }

    #[test]
    fn only_the_builtin_gmail_client_uses_the_bundled_secret() {
        let bundled = option_env!("PIPIT_GMAIL_CLIENT_SECRET")
            .map(str::trim)
            .filter(|secret| !secret.is_empty());
        assert!(
            client_secret_for(ProviderDialect::Gmail, DEFAULT_GMAIL_CLIENT_ID, None) == bundled
        );
        assert_eq!(
            client_secret_for(ProviderDialect::Gmail, "custom-client", None),
            None
        );
        assert!(
            client_secret_for(ProviderDialect::Outlook, DEFAULT_GMAIL_CLIENT_ID, None).is_none()
        );
        assert!(
            client_secret_for(
                ProviderDialect::Gmail,
                DEFAULT_GMAIL_CLIENT_ID,
                Some("user-provided"),
            ) == Some("user-provided")
        );
    }

    #[test]
    fn callback_accepts_only_its_own_host_path_and_state() {
        let request =
            "GET /callback?code=a%2Bb&state=expected HTTP/1.1\r\nHost: 127.0.0.1:5000\r\n\r\n";
        assert_eq!(
            parse_callback(request, 5000, "expected")
                .unwrap()
                .unwrap()
                .expose(),
            "a+b"
        );
        assert!(parse_callback(request, 5001, "expected").is_none());
        assert!(parse_callback(request, 5000, "wrong").is_none());
        assert!(parse_callback(
            &request.replace("&state=expected", "&state=expected&state=second"),
            5000,
            "expected"
        )
        .is_none());
    }
}
