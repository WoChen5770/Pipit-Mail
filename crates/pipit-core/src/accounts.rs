use crate::i18n;
use crate::{
    blobs::BlobStore,
    database::Database,
    oauth::{OAuthClient, OAuthCredential},
    protocol::{smtp_error, smtp_transport, ImapConnection, NETWORK_TIMEOUT},
    provider::{AuthType, Endpoint, ProviderDialect},
    secrets::{Secret, SecretKind, SecretStore},
    setup::{approved_oauth_endpoints, normalize_email, SetupProfileId},
    CoreError, Result,
};
use rusqlite::{params, OptionalExtension, Row};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

mod authorization;
#[cfg(test)]
mod tests;
use authorization::{cancelled_error, Authorizations};

const SELECT: &str = "SELECT id, display_name, email, username, provider, auth_type,
    imap_host, imap_port, imap_tls, smtp_host, smtp_port, smtp_tls,
    auto_saves_sent, sync_window_days, color, enabled, muted, auth_state FROM accounts";

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct AccountSettings {
    pub display_name: String,
    pub email: String,
    pub username: String,
    pub provider: ProviderDialect,
    pub auth_type: AuthType,
    pub imap: Endpoint,
    pub smtp: Endpoint,
    pub auto_saves_sent: bool,
    pub sync_window_days: u16,
    pub color: String,
    pub enabled: bool,
    pub muted: bool,
}

pub struct AccountDraft {
    pub settings: AccountSettings,
    pub profile: Option<SetupProfileId>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthState {
    Ready,
    ReauthRequired,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    #[serde(flatten)]
    pub settings: AccountSettings,
    pub auth_state: AuthState,
}

#[derive(Serialize, Deserialize)]
enum Credential {
    Password(String),
    Oauth2(OAuthCredential),
}

enum TokenRefresh<'a> {
    IfExpiring,
    AfterRejection(&'a Secret),
    VerifySaved,
}

impl Credential {
    fn kind(&self) -> AuthType {
        match self {
            Self::Password(_) => AuthType::Password,
            Self::Oauth2(_) => AuthType::Oauth2,
        }
    }

    fn secret(&self) -> Secret {
        match self {
            Self::Password(password) => Secret::new(password.clone()),
            Self::Oauth2(token) => Secret::new(token.access_token.clone()),
        }
    }
}

impl Drop for Credential {
    fn drop(&mut self) {
        if let Self::Password(password) = self {
            zeroize::Zeroize::zeroize(password);
        }
    }
}

pub struct Accounts {
    database: Arc<Database>,
    blobs: BlobStore,
    avatars: crate::config::DataPaths,
    secrets: Arc<dyn SecretStore>,
    oauth: OAuthClient,
    credentials_lock: Mutex<()>,
    submission: Mutex<()>,
    authorizations: Authorizations,
}

impl Accounts {
    pub fn new(
        database: Arc<Database>,
        blobs: BlobStore,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Self> {
        let avatars = blobs.paths().clone();
        Ok(Self {
            database,
            blobs,
            avatars,
            secrets,
            oauth: OAuthClient::new()?,
            credentials_lock: Mutex::new(()),
            submission: Mutex::new(()),
            authorizations: Authorizations::default(),
        })
    }

    pub fn list(&self) -> Result<Vec<Account>> {
        self.database.with_connection(|db| {
            let mut statement = db.prepare(&format!("{SELECT} ORDER BY created_at, id"))?;
            let rows = statement.query_map([], read_account)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn get(&self, id: &str) -> Result<Account> {
        self.database.with_connection(|db| {
            db.query_row(&format!("{SELECT} WHERE id=?1"), [id], read_account)
                .optional()?
                .ok_or_else(|| {
                    CoreError::NotFound(
                        i18n::pick("邮箱账户已不存在", "Mail account no longer exists").into(),
                    )
                })
        })
    }

    pub async fn test(
        &self,
        id: Option<&str>,
        draft: AccountDraft,
        password: Option<Secret>,
    ) -> Result<()> {
        let (original, settings) = self.prepare(id, draft)?;
        let candidate = password
            .map(|value| password_credential(settings.provider, value))
            .transpose()?;
        if let Some(credential) = candidate {
            if settings.auth_type != credential.kind() {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "请选择密码登录或通过浏览器授权",
                        "Choose password sign-in or authorize in your browser",
                    )
                    .into(),
                ));
            }
            verify(&settings, &credential.secret(), false).await
        } else {
            let original = original.ok_or_else(|| credentials_required(settings.auth_type))?;
            if original.settings.auth_type != settings.auth_type {
                return Err(credentials_required(settings.auth_type));
            }
            self.verify_saved(&original, &settings).await
        }
    }

    pub async fn save(
        &self,
        id: Option<&str>,
        draft: AccountDraft,
        password: Option<Secret>,
    ) -> Result<Account> {
        let _submission = self
            .submission
            .try_lock()
            .map_err(|_| submission_in_progress())?;
        let (original, settings) = self.prepare(id, draft)?;
        let candidate = password
            .map(|value| password_credential(settings.provider, value))
            .transpose()?;
        match &candidate {
            Some(credential) if credential.kind() == settings.auth_type => {
                verify(&settings, &credential.secret(), false).await?;
            }
            Some(_) => return Err(credentials_required(settings.auth_type)),
            None => {
                let account = original
                    .as_ref()
                    .filter(|account| account.settings.auth_type == settings.auth_type)
                    .ok_or_else(|| credentials_required(settings.auth_type))?;
                self.verify_saved(account, &settings).await?;
            }
        };
        self.persist(original, settings, candidate.as_ref(), None)
            .await
    }

    pub fn begin_authorization(&self) -> Result<Uuid> {
        self.authorizations.begin()
    }

    pub fn cancel_authorization(&self, attempt_id: Uuid) -> Result<bool> {
        self.authorizations.cancel(attempt_id)
    }

    pub async fn authorize(
        &self,
        id: Option<&str>,
        draft: AccountDraft,
        client_id: &str,
        client_secret: Option<Secret>,
        attempt_id: Uuid,
        open_browser: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Account> {
        let mut attempt = self.authorizations.claim(attempt_id)?;
        let _submission = self
            .submission
            .try_lock()
            .map_err(|_| submission_in_progress())?;
        let (original, settings) = self.prepare(id, draft)?;
        if settings.auth_type != AuthType::Oauth2 {
            return Err(CoreError::InvalidInput(
                i18n::pick("请选择 OAuth 登录", "Choose OAuth sign-in").into(),
            ));
        }
        let saved_client_secret = match (&original, client_secret) {
            (_, Some(secret)) => Some(secret),
            (Some(account), None) if account.settings.auth_type == AuthType::Oauth2 => {
                match self.read_credential(&account.id, AuthType::Oauth2) {
                    Ok(Credential::Oauth2(ref credential))
                        if credential.client_id == client_id.trim() =>
                    {
                        credential
                            .client_secret
                            .as_ref()
                            .map(|value| Secret::new(value.clone()))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        tokio::select! {
            biased;
            _ = &mut attempt.cancelled => Err(cancelled_error()),
            result = async {
                let credential = Credential::Oauth2(self.oauth.authorize(
                    settings.provider,
                    &settings.username,
                    client_id,
                    saved_client_secret,
                    open_browser,
                ).await?);
                verify(&settings, &credential.secret(), settings.provider == ProviderDialect::Outlook).await?;
                self.persist(original, settings, Some(&credential), Some(attempt_id)).await
            } => result,
        }
    }

    fn prepare(
        &self,
        id: Option<&str>,
        AccountDraft {
            mut settings,
            profile,
        }: AccountDraft,
    ) -> Result<(Option<Account>, AccountSettings)> {
        let original = id.map(|id| self.get(id)).transpose()?;
        if original.is_none() {
            settings.apply_setup(profile)?;
        } else if profile.is_some() {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "已保存的账户使用编辑器中的服务器设置",
                    "Use the server settings shown in the editor for this saved account",
                )
                .into(),
            ));
        }
        settings.validate()?;
        if let Some(original) = &original {
            let previous = &original.settings;
            if previous.provider != settings.provider
                || previous.email != settings.email
                || previous.username != settings.username
                || previous.imap.host != settings.imap.host
            {
                return Err(CoreError::InvalidInput(
                    i18n::pick("请添加新账户以连接另一个邮箱地址、用户名或 IMAP 服务器", "Add a new account to connect a different email address, username or IMAP server").into(),
                ));
            }
            if settings.provider != ProviderDialect::Generic
                && (previous.imap != settings.imap || previous.smtp != settings.smtp)
            {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "此账户使用已保存的 IMAP 和 SMTP 设置",
                        "This account uses its saved IMAP and SMTP settings",
                    )
                    .into(),
                ));
            }
        }
        Ok((original, settings))
    }

    async fn persist(
        &self,
        original: Option<Account>,
        settings: AccountSettings,
        credential: Option<&Credential>,
        authorization: Option<Uuid>,
    ) -> Result<Account> {
        let _guard = self.credentials_lock.lock().await;
        let id = original
            .as_ref()
            .map(|account| account.id.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        if let Some(original) = &original {
            if self.get(&id)?.settings != original.settings {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "账户设置已变更，请重新打开并保存",
                        "Account settings changed. Reopen the account editor and try saving again.",
                    )
                    .into(),
                ));
            }
        }
        let previous = if original.is_some() && credential.is_some() {
            self.secrets.get(&id, SecretKind::MailCredential)?
        } else {
            None
        };
        if let Some(attempt_id) = authorization {
            // Cancellation and the start of persistence are serialized by the attempt state.
            self.authorizations.commit(attempt_id)?;
        }
        if let Some(credential) = credential {
            self.write_credential(&id, credential)?;
        }
        let result = self.database.with_connection(|db| {
            db.execute(
                "INSERT INTO accounts(id,display_name,email,username,provider,auth_type,imap_host,imap_port,imap_tls,
                    smtp_host,smtp_port,smtp_tls,auto_saves_sent,sync_window_days,color,enabled,muted)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
                 ON CONFLICT(id) DO UPDATE SET display_name=excluded.display_name, auth_type=excluded.auth_type,
                    imap_port=excluded.imap_port, imap_tls=excluded.imap_tls, smtp_host=excluded.smtp_host,
                    smtp_port=excluded.smtp_port, smtp_tls=excluded.smtp_tls, auto_saves_sent=excluded.auto_saves_sent,
                    sync_window_days=excluded.sync_window_days, color=excluded.color, enabled=excluded.enabled,
                    muted=excluded.muted, auth_state='ready'",
                params![id, settings.display_name, settings.email, settings.username, settings.provider.as_str(),
                    settings.auth_type.as_str(), settings.imap.host, settings.imap.port, settings.imap.tls.as_str(),
                    settings.smtp.host, settings.smtp.port, settings.smtp.tls.as_str(), settings.auto_saves_sent,
                    settings.sync_window_days, settings.color, settings.enabled, settings.muted],
            )?;
            Ok(())
        });
        if result.is_err() && credential.is_some() {
            let _ = self.restore_credential(&id, previous.as_ref());
        }
        result?;
        self.get(&id)
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        let _guard = self.credentials_lock.lock().await;
        self.get(id)?;
        let previous = self
            .secrets
            .get(id, SecretKind::MailCredential)
            .ok()
            .flatten();
        let legacy_password = if previous.is_none() {
            self.secrets.get(id, SecretKind::Password).ok().flatten()
        } else {
            None
        };
        self.secrets.delete_account(id)?;
        let removed = self.database.with_connection(|db| {
            db.execute("DELETE FROM accounts WHERE id=?1", [id])?;
            Ok(())
        });
        if removed.is_err() {
            if let Some(password) = legacy_password {
                let _ = self
                    .secrets
                    .set(id, SecretKind::Password, password.expose());
            } else {
                let _ = self.restore_credential(id, previous.as_ref());
            }
        }
        removed?;
        // Search deletion is queued by SQLite triggers. GC also runs periodically.
        crate::avatars::remove_files(&self.avatars, id)?;
        let _ = self.blobs.gc();
        Ok(())
    }

    pub async fn avatar_access_token(&self, account: &Account) -> Result<Option<Secret>> {
        if account.settings.auth_type != AuthType::Oauth2 {
            return Ok(None);
        }
        self.auth_secret(account).await.map(Some)
    }

    pub fn retry_credential_access(&self) {
        self.secrets.retry_access();
    }

    pub async fn auth_secret(&self, account: &Account) -> Result<Secret> {
        self.credential_for(account, TokenRefresh::IfExpiring).await
    }

    pub(crate) async fn refresh_after_rejection(
        &self,
        account: &Account,
        rejected: &Secret,
    ) -> Result<Secret> {
        self.credential_for(account, TokenRefresh::AfterRejection(rejected))
            .await
    }

    async fn verify_saved(&self, account: &Account, settings: &AccountSettings) -> Result<()> {
        let secret = self
            .credential_for(account, TokenRefresh::VerifySaved)
            .await?;
        match verify(settings, &secret, false).await {
            Err(CoreError::Authentication(_)) if settings.auth_type == AuthType::Oauth2 => {
                let secret = self.refresh_after_rejection(account, &secret).await?;
                verify(settings, &secret, false).await
            }
            result => result,
        }
    }

    async fn credential_for(&self, account: &Account, refresh: TokenRefresh<'_>) -> Result<Secret> {
        let _guard = self.credentials_lock.lock().await;
        let latest = self.get(&account.id)?;
        if latest.settings.auth_type != account.settings.auth_type {
            return Err(CoreError::Authentication(
                i18n::pick(
                    "账户登录方式已变更，请重试",
                    "The account sign-in method changed. Try again.",
                )
                .into(),
            ));
        }
        let reauth_required = latest.auth_state == AuthState::ReauthRequired;
        if reauth_required
            && !(matches!(refresh, TokenRefresh::VerifySaved)
                && latest.settings.auth_type == AuthType::Oauth2)
        {
            return Err(credentials_required(latest.settings.auth_type));
        }
        let mut credential = match self.read_credential(&account.id, account.settings.auth_type) {
            Err(error @ CoreError::ReauthorizationRequired(_)) => {
                self.set_auth_state(&account.id, AuthState::ReauthRequired)?;
                return Err(error);
            }
            result => result?,
        };
        if let Credential::Oauth2(token) = &mut credential {
            let rejected = matches!(
                refresh,
                TokenRefresh::AfterRejection(secret) if token.access_token == secret.expose()
            );
            if reauth_required || rejected || token.needs_refresh() {
                if let Err(error) = self.oauth.refresh(account.settings.provider, token).await {
                    if matches!(error, CoreError::ReauthorizationRequired(_)) {
                        self.set_auth_state(&account.id, AuthState::ReauthRequired)?;
                    }
                    return Err(error);
                }
                self.write_credential(&account.id, &credential)?;
                if reauth_required {
                    self.set_auth_state(&account.id, AuthState::Ready)?;
                }
            }
        }
        Ok(credential.secret())
    }

    pub async fn imap(&self, account: &Account) -> Result<ImapConnection> {
        let settings = &account.settings;
        let secret = self.auth_secret(account).await?;
        match connect_imap(settings, &secret).await {
            Err(CoreError::Authentication(_)) if settings.auth_type == AuthType::Oauth2 => {
                let refreshed = self.refresh_after_rejection(account, &secret).await?;
                connect_imap(settings, &refreshed).await
            }
            result => result,
        }
    }

    pub fn set_auth_state(&self, id: &str, state: AuthState) -> Result<()> {
        self.database.with_connection(|db| {
            db.execute(
                "UPDATE accounts SET auth_state=?2 WHERE id=?1",
                params![
                    id,
                    match state {
                        AuthState::Ready => "ready",
                        AuthState::ReauthRequired => "reauth_required",
                    }
                ],
            )?;
            Ok(())
        })
    }

    fn read_credential(&self, id: &str, kind: AuthType) -> Result<Credential> {
        if let Some(value) = self.secrets.get(id, SecretKind::MailCredential)? {
            let credential: Credential =
                serde_json::from_str(value.expose()).map_err(|_| credentials_required(kind))?;
            if credential.kind() == kind {
                return Ok(credential);
            }
        } else if kind == AuthType::Password {
            if let Some(value) = self.secrets.get(id, SecretKind::Password)? {
                return Ok(Credential::Password(value.expose().into()));
            }
        }
        Err(credentials_required(kind))
    }

    fn write_credential(&self, id: &str, credential: &Credential) -> Result<()> {
        let encoded = zeroize::Zeroizing::new(serde_json::to_string(credential).map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "无法编码账户凭据",
                    "Could not encode the account credentials",
                )
                .into(),
            )
        })?);
        self.secrets.set(id, SecretKind::MailCredential, &encoded)
    }

    fn restore_credential(&self, id: &str, previous: Option<&Secret>) -> Result<()> {
        match previous {
            Some(value) => self
                .secrets
                .set(id, SecretKind::MailCredential, value.expose()),
            None => self.secrets.delete(id, SecretKind::MailCredential),
        }
    }
}

fn password_credential(provider: ProviderDialect, value: Secret) -> Result<Credential> {
    let value = if provider == ProviderDialect::Gmail {
        Secret::new(
            value
                .expose()
                .chars()
                .filter(|ch| !ch.is_ascii_whitespace())
                .collect(),
        )
    } else {
        value
    };
    if value.expose().is_empty() || value.expose().chars().any(char::is_control) {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "请填写有效的密码、授权码或应用专用密码",
                "Enter a valid password, authorization code or app password",
            )
            .into(),
        ));
    }
    Ok(Credential::Password(value.expose().into()))
}

fn credentials_required(kind: AuthType) -> CoreError {
    match kind {
        AuthType::Password => CoreError::Authentication(
            i18n::pick(
                "请填写账户密码、授权码或应用专用密码",
                "Enter the account password, authorization code or app password",
            )
            .into(),
        ),
        AuthType::Oauth2 => CoreError::ReauthorizationRequired(
            i18n::pick(
                "请通过浏览器重新授权此账户",
                "Authorize this account again in your browser",
            )
            .into(),
        ),
    }
}

fn submission_in_progress() -> CoreError {
    CoreError::InvalidInput(
        i18n::pick(
            "正在验证并保存邮箱账户，请稍候",
            "The account is being verified and saved. Wait for it to finish.",
        )
        .into(),
    )
}

async fn verify(settings: &AccountSettings, secret: &Secret, retry_imap: bool) -> Result<()> {
    let imap = async {
        let mut connection = match connect_imap(settings, secret).await {
            Err(CoreError::Authentication(_)) if retry_imap => {
                tokio::time::sleep(std::time::Duration::from_millis(750)).await;
                connect_imap(settings, secret).await?
            }
            result => result?,
        };
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            connection.session.logout(),
        )
        .await;
        Ok(())
    };
    let smtp = async {
        let transport = smtp_transport(
            &settings.smtp,
            &settings.username,
            settings.auth_type,
            secret,
        )?;
        if !tokio::time::timeout(NETWORK_TIMEOUT, transport.test_connection())
            .await
            .map_err(|_| {
                CoreError::Network(
                    i18n::pick(
                        "SMTP 连接超时，请检查地址和网络",
                        "The SMTP connection timed out. Check the server address and network.",
                    )
                    .into(),
                )
            })?
            .map_err(smtp_error)?
        {
            return Err(CoreError::Network(
                i18n::pick(
                    "SMTP 已连接但未通过会话检测",
                    "SMTP connected but failed the session check",
                )
                .into(),
            ));
        }
        Ok(())
    };
    tokio::try_join!(imap, smtp).map(|_| ())
}

async fn connect_imap(settings: &AccountSettings, secret: &Secret) -> Result<ImapConnection> {
    ImapConnection::connect(
        &settings.imap,
        settings.provider,
        &settings.username,
        settings.auth_type,
        secret,
    )
    .await
}

impl AccountSettings {
    fn apply_setup(&mut self, profile: Option<SetupProfileId>) -> Result<()> {
        let (email, domain) = normalize_email(&self.email)?;
        if self.username.trim().is_empty() || self.username.trim() == self.email.trim() {
            self.username.clone_from(&email);
        }
        self.email = email;
        if let Some(profile) = profile {
            let profile = profile.for_domain(&domain)?;
            if self.provider != profile.provider
                || self.imap != profile.imap
                || self.smtp != profile.smtp
                || (!profile.allow_username_override && self.username != self.email)
            {
                return Err(CoreError::InvalidInput(
                    i18n::pick("设置与所选服务商不匹配，请重新选择服务商", "These settings do not match the selected provider. Select the provider again.").into(),
                ));
            }
            if !profile
                .sign_in
                .iter()
                .any(|option| option.auth_type == self.auth_type)
            {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "该服务商不支持此登录方式",
                        "This provider does not support this sign-in method",
                    )
                    .into(),
                ));
            }
        } else if self.provider != ProviderDialect::Generic {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请选择邮箱服务商或手动设置",
                    "Choose a mail provider or manual setup",
                )
                .into(),
            ));
        }
        Ok(())
    }

    fn validate(&mut self) -> Result<()> {
        self.email = self.email.trim().into();
        self.username = self.username.trim().into();
        if self.username.is_empty() {
            self.username.clone_from(&self.email);
        }
        self.display_name = self.display_name.trim().into();
        if self.display_name.is_empty() {
            self.display_name.clone_from(&self.email);
        }
        if self.email.chars().any(char::is_control)
            || self.email.parse::<lettre::Address>().is_err()
            || self.username.chars().any(char::is_control)
            || self.display_name.chars().any(char::is_control)
        {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请填写有效的邮箱地址和登录名",
                    "Enter a valid email address and username",
                )
                .into(),
            ));
        }
        if !matches!(self.sync_window_days, 0 | 30 | 90 | 365) {
            return Err(CoreError::InvalidInput(
                i18n::pick("请选择有效的同步时间范围", "Choose a valid sync range").into(),
            ));
        }
        if self.color.len() != 7
            || !self.color.starts_with('#')
            || !self.color[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "账户颜色应为六位十六进制颜色值",
                    "Use a six-digit hex color for the account",
                )
                .into(),
            ));
        }
        if !self.provider.supports_auth_type(self.auth_type) {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "该服务商不支持此登录方式",
                    "This provider does not support this sign-in method",
                )
                .into(),
            ));
        }
        self.imap.validate("IMAP")?;
        self.smtp.validate("SMTP")?;
        if self.auth_type == AuthType::Oauth2
            && !approved_oauth_endpoints(self.provider, &self.imap, &self.smtp)
        {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "OAuth 需要此服务商认可的 IMAP 和 SMTP 服务器设置",
                    "OAuth requires the IMAP and SMTP settings supported by this provider",
                )
                .into(),
            ));
        }
        self.auto_saves_sent = self.provider.saves_sent_on_server(self.auto_saves_sent);
        Ok(())
    }
}

fn read_enum<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    let value: String = row.get(index)?;
    serde_json::from_value(serde_json::Value::String(value)).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn read_account(row: &Row<'_>) -> rusqlite::Result<Account> {
    let provider: ProviderDialect = read_enum(row, 4)?;
    Ok(Account {
        id: row.get(0)?,
        settings: AccountSettings {
            display_name: row.get(1)?,
            email: row.get(2)?,
            username: row.get(3)?,
            provider,
            auth_type: read_enum(row, 5)?,
            imap: Endpoint {
                host: row.get(6)?,
                port: row.get(7)?,
                tls: read_enum(row, 8)?,
            },
            smtp: Endpoint {
                host: row.get(9)?,
                port: row.get(10)?,
                tls: read_enum(row, 11)?,
            },
            auto_saves_sent: provider.saves_sent_on_server(row.get(12)?),
            sync_window_days: row.get(13)?,
            color: row.get(14)?,
            enabled: row.get(15)?,
            muted: row.get(16)?,
        },
        auth_state: read_enum(row, 17)?,
    })
}
