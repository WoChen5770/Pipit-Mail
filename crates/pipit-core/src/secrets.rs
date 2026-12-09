use crate::i18n;
use crate::{CoreError, Result};
use std::{collections::HashMap, fmt, sync::Mutex};
use zeroize::Zeroizing;

#[cfg(target_os = "macos")]
mod macos_vault;
#[cfg(target_os = "windows")]
mod windows_record;

#[cfg(target_os = "macos")]
pub use macos_vault::OsSecretStore;

#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secret([REDACTED])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(target_os = "macos", serde(rename_all = "snake_case"))]
pub enum SecretKind {
    Password,
    AccessToken,
    RefreshToken,
    MailCredential,
    ModelApiKey,
}

impl SecretKind {
    const ALL: [Self; 4] = [
        Self::Password,
        Self::AccessToken,
        Self::RefreshToken,
        Self::MailCredential,
    ];

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn name(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::AccessToken => "access_token",
            Self::RefreshToken => "refresh_token",
            Self::MailCredential => "mail_credential",
            Self::ModelApiKey => "model_api_key",
        }
    }
}

pub trait SecretStore: Send + Sync {
    fn set(&self, account_id: &str, kind: SecretKind, value: &str) -> Result<()>;
    fn get(&self, account_id: &str, kind: SecretKind) -> Result<Option<Secret>>;
    fn delete(&self, account_id: &str, kind: SecretKind) -> Result<()>;
    fn retry_access(&self) {}
    fn delete_account(&self, account_id: &str) -> Result<()> {
        for kind in SecretKind::ALL {
            self.delete(account_id, kind)?;
        }
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
#[derive(Default)]
pub struct OsSecretStore;

#[cfg(not(target_os = "macos"))]
impl OsSecretStore {
    pub fn new(_: &str) -> Self {
        Self
    }

    pub fn new_model(_: &str) -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
impl OsSecretStore {
    fn entry(account_id: &str, kind: SecretKind) -> Result<keyring::Entry> {
        uuid::Uuid::parse_str(account_id).map_err(|_| {
            CoreError::InvalidInput(i18n::pick("账户 ID 无效", "Invalid account ID").into())
        })?;
        let service = if kind == SecretKind::ModelApiKey {
            "io.pipit.mail.email-ai"
        } else {
            "io.pipit.mail"
        };
        keyring::Entry::new(service, &format!("{account_id}:{}", kind.name())).map_err(|_| {
            CoreError::Authentication(
                i18n::pick(
                    "无法打开系统凭据库",
                    "Could not open the system credential store",
                )
                .into(),
            )
        })
    }
}

#[cfg(target_os = "windows")]
impl SecretStore for OsSecretStore {
    fn set(&self, account_id: &str, kind: SecretKind, value: &str) -> Result<()> {
        if kind == SecretKind::MailCredential {
            return windows_record::write(account_id, value);
        }
        Self::entry(account_id, kind)?
            .set_password(value)
            .map_err(|_| CoreError::Authentication(i18n::pick("无法保存凭据，请允许访问系统凭据库", "Could not save the credential. Allow access to the system credential store.").into()))
    }
    fn get(&self, account_id: &str, kind: SecretKind) -> Result<Option<Secret>> {
        if kind == SecretKind::MailCredential {
            return windows_record::read(account_id);
        }
        match Self::entry(account_id, kind)?.get_password() {
            Ok(value) => Ok(Some(Secret::new(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(CoreError::Authentication(
                i18n::pick("无法读取凭据，请检查系统凭据库权限", "Could not read the credential. Check permissions for the system credential store.").into(),
            )),
        }
    }
    fn delete(&self, account_id: &str, kind: SecretKind) -> Result<()> {
        if kind == SecretKind::MailCredential {
            return windows_record::delete(account_id);
        }
        match Self::entry(account_id, kind)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(CoreError::Authentication(
                i18n::pick("无法删除系统凭据，请检查访问权限", "Could not delete the credential. Check permissions for the system credential store.").into(),
            )),
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
impl SecretStore for OsSecretStore {
    fn set(&self, _: &str, _: SecretKind, _: &str) -> Result<()> {
        Err(CoreError::Authentication(
            i18n::pick(
                "此平台没有配置原生凭据库",
                "The system credential store is not configured on this platform",
            )
            .into(),
        ))
    }
    fn get(&self, _: &str, _: SecretKind) -> Result<Option<Secret>> {
        Err(CoreError::Authentication(
            i18n::pick(
                "此平台没有配置原生凭据库",
                "The system credential store is not configured on this platform",
            )
            .into(),
        ))
    }
    fn delete(&self, _: &str, _: SecretKind) -> Result<()> {
        Err(CoreError::Authentication(
            i18n::pick(
                "此平台没有配置原生凭据库",
                "The system credential store is not configured on this platform",
            )
            .into(),
        ))
    }
}

#[derive(Default)]
pub struct MemorySecretStore {
    secrets: Mutex<HashMap<(String, SecretKind), Secret>>,
}

impl SecretStore for MemorySecretStore {
    fn set(&self, account_id: &str, kind: SecretKind, value: &str) -> Result<()> {
        self.secrets
            .lock()
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "凭据锁不可用",
                        "Credential access is temporarily unavailable",
                    )
                    .into(),
                )
            })?
            .insert((account_id.into(), kind), Secret::new(value.into()));
        Ok(())
    }
    fn get(&self, account_id: &str, kind: SecretKind) -> Result<Option<Secret>> {
        Ok(self
            .secrets
            .lock()
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "凭据锁不可用",
                        "Credential access is temporarily unavailable",
                    )
                    .into(),
                )
            })?
            .get(&(account_id.into(), kind))
            .cloned())
    }
    fn delete(&self, account_id: &str, kind: SecretKind) -> Result<()> {
        self.secrets
            .lock()
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "凭据锁不可用",
                        "Credential access is temporarily unavailable",
                    )
                    .into(),
                )
            })?
            .remove(&(account_id.into(), kind));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_model_keys_are_saved_replaced_and_removed_in_their_own_namespace() {
        struct Entries(String);
        impl Drop for Entries {
            fn drop(&mut self) {
                let store = OsSecretStore::new_model("io.pipit.mail.test");
                let _ = store.delete(&self.0, SecretKind::Password);
                let _ = store.delete(&self.0, SecretKind::ModelApiKey);
            }
        }

        let entries = Entries(uuid::Uuid::new_v4().to_string());
        let id = &entries.0;
        let store = OsSecretStore::new_model("io.pipit.mail.test");
        store
            .set(id, SecretKind::Password, "synthetic-mail")
            .unwrap();
        store
            .set(id, SecretKind::ModelApiKey, "synthetic-model")
            .unwrap();
        store.delete_account(id).unwrap();
        let reopened = OsSecretStore::new_model("io.pipit.mail.test");
        assert_eq!(
            reopened
                .get(id, SecretKind::ModelApiKey)
                .unwrap()
                .unwrap()
                .expose(),
            "synthetic-model"
        );
        store
            .set(id, SecretKind::ModelApiKey, "synthetic-replacement")
            .unwrap();
        assert_eq!(
            reopened
                .get(id, SecretKind::ModelApiKey)
                .unwrap()
                .unwrap()
                .expose(),
            "synthetic-replacement"
        );
        store.delete(id, SecretKind::ModelApiKey).unwrap();
        store.delete(id, SecretKind::ModelApiKey).unwrap();
        assert!(reopened.get(id, SecretKind::ModelApiKey).unwrap().is_none());
    }

    #[test]
    fn secrets_are_redacted_and_account_cleanup_is_idempotent() {
        let store = MemorySecretStore::default();
        store
            .set("a", SecretKind::Password, "do-not-log-me")
            .unwrap();
        store
            .set("a", SecretKind::RefreshToken, "refresh-secret")
            .unwrap();
        store
            .set("b", SecretKind::Password, "other-account")
            .unwrap();
        let secret = store.get("a", SecretKind::Password).unwrap().unwrap();
        assert_eq!(secret.expose(), "do-not-log-me");
        assert!(!format!("{secret:?}").contains("do-not-log-me"));
        store.delete_account("a").unwrap();
        store.delete_account("a").unwrap();
        assert!(store.get("a", SecretKind::RefreshToken).unwrap().is_none());
        assert!(store.get("b", SecretKind::Password).unwrap().is_some());
    }
}
