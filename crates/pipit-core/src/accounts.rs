use crate::{
    blobs::BlobStore,
    database::Database,
    oauth::{OAuthClient, OAuthCredential},
    protocol::{smtp_error, smtp_transport, ImapConnection, NETWORK_TIMEOUT},
    provider::{AuthType, Endpoint, ProviderDialect},
    secrets::{Secret, SecretKind, SecretStore},
    CoreError, Result,
};
use rusqlite::{params, OptionalExtension, Row};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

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
                .ok_or_else(|| CoreError::NotFound("邮箱账户已不存在".into()))
        })
    }

    pub async fn test(
        &self,
        id: Option<&str>,
        mut settings: AccountSettings,
        password: Option<Secret>,
    ) -> Result<()> {
        settings.validate()?;
        let original = self.check_identity(id, &settings)?;
        let candidate = password
            .map(|value| password_credential(settings.provider, value))
            .transpose()?;
        if let Some(credential) = candidate {
            if settings.auth_type != credential.kind() {
                return Err(CoreError::InvalidInput(
                    "请选择密码登录或通过浏览器授权".into(),
                ));
            }
            verify(&settings, &credential.secret()).await
        } else {
            let original = original.ok_or_else(|| credentials_required(settings.auth_type))?;
            if original.settings.auth_type != settings.auth_type {
                return Err(credentials_required(settings.auth_type));
            }
            let secret = self.auth_secret(&original, false).await?;
            verify(&settings, &secret).await
        }
    }

    pub async fn save(
        &self,
        id: Option<&str>,
        mut settings: AccountSettings,
        password: Option<Secret>,
    ) -> Result<Account> {
        settings.validate()?;
        let original = self.check_identity(id, &settings)?;
        let candidate = password
            .map(|value| password_credential(settings.provider, value))
            .transpose()?;
        let secret = match &candidate {
            Some(credential) if credential.kind() == settings.auth_type => credential.secret(),
            Some(_) => return Err(credentials_required(settings.auth_type)),
            None => {
                let account = original
                    .as_ref()
                    .filter(|account| account.settings.auth_type == settings.auth_type)
                    .ok_or_else(|| credentials_required(settings.auth_type))?;
                self.auth_secret(account, false).await?
            }
        };
        verify(&settings, &secret).await?;
        self.persist(original, settings, candidate.as_ref()).await
    }

    pub async fn authorize(
        &self,
        id: Option<&str>,
        mut settings: AccountSettings,
        client_id: &str,
        client_secret: Option<Secret>,
        open_browser: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Account> {
        settings.validate()?;
        if settings.auth_type != AuthType::Oauth2 {
            return Err(CoreError::InvalidInput("请选择 OAuth 登录".into()));
        }
        let original = self.check_identity(id, &settings)?;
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
        let credential = Credential::Oauth2(
            self.oauth
                .authorize(
                    settings.provider,
                    &settings.username,
                    client_id,
                    saved_client_secret,
                    open_browser,
                )
                .await?,
        );
        verify(&settings, &credential.secret()).await?;
        self.persist(original, settings, Some(&credential)).await
    }

    fn check_identity(
        &self,
        id: Option<&str>,
        settings: &AccountSettings,
    ) -> Result<Option<Account>> {
        let original = id.map(|id| self.get(id)).transpose()?;
        if let Some(original) = &original {
            let previous = &original.settings;
            if previous.provider != settings.provider
                || previous.email != settings.email
                || previous.username != settings.username
                || previous.imap.host != settings.imap.host
            {
                return Err(CoreError::InvalidInput(
                    "请添加新账户以连接另一个邮箱地址、用户名或 IMAP 服务器".into(),
                ));
            }
        }
        Ok(original)
    }

    async fn persist(
        &self,
        original: Option<Account>,
        settings: AccountSettings,
        credential: Option<&Credential>,
    ) -> Result<Account> {
        let _guard = self.credentials_lock.lock().await;
        let id = original
            .as_ref()
            .map(|account| account.id.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        if let Some(original) = &original {
            if self.get(&id)?.settings != original.settings {
                return Err(CoreError::InvalidInput(
                    "账户设置已变更，请重新打开并保存".into(),
                ));
            }
        }
        let previous = if original.is_some() && credential.is_some() {
            self.secrets.get(&id, SecretKind::MailCredential)?
        } else {
            None
        };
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
            self.restore_credential(&id, previous.as_ref())?;
        }
        result?;
        self.get(&id)
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        let _guard = self.credentials_lock.lock().await;
        self.get(id)?;
        let previous = self.secrets.get(id, SecretKind::MailCredential)?;
        let legacy_password = if previous.is_none() {
            self.secrets.get(id, SecretKind::Password)?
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
                self.secrets
                    .set(id, SecretKind::Password, password.expose())?;
            } else {
                self.restore_credential(id, previous.as_ref())?;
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
        self.auth_secret(account, false).await.map(Some)
    }

    pub fn retry_credential_access(&self) {
        self.secrets.retry_access();
    }

    pub async fn auth_secret(&self, account: &Account, force_refresh: bool) -> Result<Secret> {
        let _guard = self.credentials_lock.lock().await;
        let latest = self.get(&account.id)?;
        if latest.settings.auth_type != account.settings.auth_type {
            return Err(CoreError::Authentication(
                "账户登录方式已变更，请重试".into(),
            ));
        }
        if latest.auth_state == AuthState::ReauthRequired && !force_refresh {
            return Err(credentials_required(latest.settings.auth_type));
        }
        let mut credential = self.read_credential(&account.id, account.settings.auth_type)?;
        if let Credential::Oauth2(token) = &mut credential {
            if force_refresh || token.needs_refresh() {
                if let Err(error) = self.oauth.refresh(account.settings.provider, token).await {
                    if matches!(error, CoreError::Authentication(_)) {
                        self.set_auth_state(&account.id, AuthState::ReauthRequired)?;
                    }
                    return Err(error);
                }
                self.write_credential(&account.id, &credential)?;
                self.set_auth_state(&account.id, AuthState::Ready)?;
            }
        }
        Ok(credential.secret())
    }

    pub async fn imap(&self, account: &Account) -> Result<ImapConnection> {
        let settings = &account.settings;
        let secret = self.auth_secret(account, false).await?;
        let connect = |secret: Secret| async move {
            ImapConnection::connect(
                &settings.imap,
                settings.provider,
                &settings.username,
                settings.auth_type,
                &secret,
            )
            .await
        };
        match connect(secret).await {
            Err(CoreError::Authentication(_)) if settings.auth_type == AuthType::Oauth2 => {
                let result = connect(self.auth_secret(account, true).await?).await;
                if matches!(result, Err(CoreError::Authentication(_))) {
                    self.set_auth_state(&account.id, AuthState::ReauthRequired)?;
                }
                result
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
            let credential: Credential = serde_json::from_str(value.expose())
                .map_err(|_| CoreError::Authentication("账户凭据无法读取，请重新登录".into()))?;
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
        let encoded = zeroize::Zeroizing::new(
            serde_json::to_string(credential)
                .map_err(|_| CoreError::Internal("无法编码账户凭据".into()))?,
        );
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
            "请填写有效的密码、授权码或应用专用密码".into(),
        ));
    }
    Ok(Credential::Password(value.expose().into()))
}

fn credentials_required(kind: AuthType) -> CoreError {
    CoreError::Authentication(
        match kind {
            AuthType::Password => "请填写账户密码、授权码或应用专用密码",
            AuthType::Oauth2 => "请通过浏览器重新授权此账户",
        }
        .into(),
    )
}

async fn verify(settings: &AccountSettings, secret: &Secret) -> Result<()> {
    let imap = async {
        let mut connection = ImapConnection::connect(
            &settings.imap,
            settings.provider,
            &settings.username,
            settings.auth_type,
            secret,
        )
        .await?;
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
            .map_err(|_| CoreError::Network("SMTP 连接超时，请检查地址和网络".into()))?
            .map_err(smtp_error)?
        {
            return Err(CoreError::Network("SMTP 已连接但未通过会话检测".into()));
        }
        Ok(())
    };
    tokio::try_join!(imap, smtp).map(|_| ())
}

impl AccountSettings {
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
                "请填写有效的邮箱地址和登录名".into(),
            ));
        }
        if !matches!(self.sync_window_days, 0 | 30 | 90 | 365) {
            return Err(CoreError::InvalidInput("请选择有效的同步时间范围".into()));
        }
        if self.color.len() != 7
            || !self.color.starts_with('#')
            || !self.color[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(CoreError::InvalidInput(
                "账户颜色应为六位十六进制颜色值".into(),
            ));
        }
        let preset = self.provider.preset();
        if !preset.auth_types.contains(&self.auth_type) {
            return Err(CoreError::InvalidInput("该服务商不支持此登录方式".into()));
        }
        if self.provider == ProviderDialect::Generic {
            self.imap.validate("IMAP")?;
            self.smtp.validate("SMTP")?;
        } else {
            self.imap = preset.imap;
            self.smtp = preset.smtp;
            self.auto_saves_sent = preset.auto_saves_sent;
        }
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
