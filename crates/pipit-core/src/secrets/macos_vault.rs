use super::{Secret, SecretKind, SecretStore};
use crate::i18n;
use crate::{CoreError, Result};
use core_foundation::base::TCFType;
use security_framework::os::macos::{
    keychain::{SecKeychain, SecPreferencesDomain},
    keychain_item::SecKeychainItem,
};
use security_framework_sys::{
    base::errSecItemNotFound as ITEM_NOT_FOUND,
    keychain::{SecKeychainAddGenericPassword, SecKeychainFindGenericPassword},
    keychain_item::SecKeychainItemDelete,
};
use std::{
    collections::{HashMap, HashSet},
    ptr,
    sync::Mutex,
};
use zeroize::Zeroizing;

const SERVICE: &str = "io.pipit.mail";
const UNIFIED_VAULT_PREFIX: &str = "secrets-v1:";
const LEGACY_ACCOUNTS_VAULT_PREFIX: &str = "accounts-v1:";
const LEGACY_MODEL_VAULT_PREFIX: &str = "email-ai-v1:";

type Credentials = HashMap<String, HashMap<SecretKind, Zeroizing<String>>>;

#[derive(Default)]
enum Access {
    #[default]
    Unopened,
    Open(Vault),
    Failed(OpenError),
}

#[derive(Clone, Copy)]
enum OpenError {
    Unavailable,
    InvalidContents,
}

impl OpenError {
    fn error(self) -> CoreError {
        match self {
            Self::Unavailable => keychain_error(),
            Self::InvalidContents => CoreError::Storage(
                i18n::pick(
                    "PipitMail 的钥匙串记录格式无效",
                    "The PipitMail Keychain record has an invalid format",
                )
                .into(),
            ),
        }
    }
}

pub struct OsSecretStore {
    name: String,
    legacy_names: Vec<String>,
    access: Mutex<Access>,
    #[cfg(test)]
    keychain: Option<SecKeychain>,
}

impl OsSecretStore {
    pub fn new(profile: &str) -> Self {
        Self {
            name: format!("{UNIFIED_VAULT_PREFIX}{profile}"),
            legacy_names: vec![
                format!("{LEGACY_ACCOUNTS_VAULT_PREFIX}{profile}"),
                format!("{LEGACY_MODEL_VAULT_PREFIX}{profile}"),
            ],
            access: Mutex::default(),
            #[cfg(test)]
            keychain: None,
        }
    }

    pub fn new_model(profile: &str) -> Self {
        Self::new(profile)
    }

    fn with_vault<T>(&self, operation: impl FnOnce(&mut Vault) -> Result<T>) -> Result<T> {
        let mut access = self.access.lock().map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "凭据锁不可用",
                    "Credential access is temporarily unavailable",
                )
                .into(),
            )
        })?;
        if matches!(*access, Access::Unopened) {
            *access = match self.open() {
                Ok(vault) => Access::Open(vault),
                Err(error) => Access::Failed(error),
            };
        }
        match &mut *access {
            Access::Open(vault) => {
                let result = operation(vault);
                vault.needs_retry = result.is_err();
                result
            }
            Access::Failed(error) => Err(error.error()),
            Access::Unopened => unreachable!(),
        }
    }

    fn open(&self) -> std::result::Result<Vault, OpenError> {
        #[cfg(test)]
        if let Some(keychain) = &self.keychain {
            return Vault::open(keychain.clone(), &self.name, &self.legacy_names);
        }
        let keychain = SecKeychain::default_for_domain(SecPreferencesDomain::User)
            .map_err(|_| OpenError::Unavailable)?;
        Vault::open(keychain, &self.name, &self.legacy_names)
    }

    fn remove(&self, account_id: &str, kinds: &[SecretKind]) -> Result<()> {
        validate_account(account_id)?;
        self.with_vault(|vault| {
            for &kind in kinds {
                let name = legacy_name(account_id, kind);
                if let Some(item) = vault.find_item(&name)? {
                    remove_item(item)?;
                }
                vault.blocked_legacy.remove(&name);
            }
            let mut next = vault.credentials.clone();
            let Some(entries) = next.get_mut(account_id) else {
                return Ok(());
            };
            let count = entries.len();
            entries.retain(|kind, _| !kinds.contains(kind));
            if count == entries.len() {
                return Ok(());
            }
            if entries.is_empty() {
                next.remove(account_id);
            }
            vault.persist(&self.name, next)
        })
    }
}

impl SecretStore for OsSecretStore {
    fn get(&self, account_id: &str, kind: SecretKind) -> Result<Option<Secret>> {
        validate_account(account_id)?;
        self.with_vault(|vault| {
            if let Some(value) = vault
                .credentials
                .get(account_id)
                .and_then(|entries| entries.get(&kind))
            {
                return Ok(Some(Secret(value.clone())));
            }

            let old_name = legacy_name(account_id, kind);
            if vault.blocked_legacy.contains(&old_name) {
                return Err(keychain_error());
            }
            match vault.keychain.find_generic_password(SERVICE, &old_name) {
                Ok((data, old_item)) => {
                    let value = std::str::from_utf8(&data)
                        .map(Into::into)
                        .map_err(|_| OpenError::InvalidContents.error())?;
                    let secret = Secret::new(value);
                    if let Err(error) = vault.store(&self.name, account_id, kind, &secret.0) {
                        vault.blocked_legacy.insert(old_name);
                        return Err(error);
                    }
                    // Keep the committed copy even if the old item can't be removed now.
                    let _ = remove_item(old_item);
                    Ok(Some(secret))
                }
                Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
                Err(_) => {
                    vault.blocked_legacy.insert(old_name);
                    Err(keychain_error())
                }
            }
        })
    }

    fn set(&self, account_id: &str, kind: SecretKind, value: &str) -> Result<()> {
        validate_account(account_id)?;
        let secret = Zeroizing::new(value.to_owned());
        self.with_vault(|vault| vault.store(&self.name, account_id, kind, &secret))
    }

    fn delete(&self, account_id: &str, kind: SecretKind) -> Result<()> {
        self.remove(account_id, &[kind])
    }

    fn delete_account(&self, account_id: &str) -> Result<()> {
        self.remove(account_id, &SecretKind::ALL)
    }

    fn retry_access(&self) {
        if let Ok(mut access) = self.access.lock() {
            let should_retry = match &*access {
                Access::Failed(_) => true,
                Access::Open(vault) => vault.needs_retry,
                Access::Unopened => false,
            };
            if should_retry {
                *access = Access::Unopened;
            }
        }
    }
}

struct Vault {
    keychain: SecKeychain,
    item: Option<SecKeychainItem>,
    credentials: Credentials,
    blocked_legacy: HashSet<String>,
    needs_retry: bool,
}

impl Vault {
    fn open(
        keychain: SecKeychain,
        name: &str,
        legacy_names: &[String],
    ) -> std::result::Result<Self, OpenError> {
        let (mut credentials, item) = match keychain.find_generic_password(SERVICE, name) {
            Ok((data, item)) => (
                serde_json::from_slice(&data).map_err(|_| OpenError::InvalidContents)?,
                Some(item),
            ),
            Err(error) if error.code() == ITEM_NOT_FOUND => (Credentials::new(), None),
            Err(_) => return Err(OpenError::Unavailable),
        };
        if item.is_none() {
            let mut legacy_items = Vec::new();
            for legacy_name in legacy_names {
                match keychain.find_generic_password(SERVICE, legacy_name) {
                    Ok((data, legacy_item)) => {
                        let legacy: Credentials = serde_json::from_slice(&data)
                            .map_err(|_| OpenError::InvalidContents)?;
                        merge_credentials(&mut credentials, legacy);
                        legacy_items.push(legacy_item);
                    }
                    Err(error) if error.code() == ITEM_NOT_FOUND => {}
                    Err(_) => return Err(OpenError::Unavailable),
                }
            }
            if !legacy_items.is_empty() {
                let data = Zeroizing::new(
                    serde_json::to_vec(&credentials).map_err(|_| OpenError::InvalidContents)?,
                );
                let item = add_item(&keychain, name, &data).map_err(|_| OpenError::Unavailable)?;
                for legacy_item in legacy_items {
                    let _ = remove_item(legacy_item);
                }
                return Ok(Self {
                    keychain,
                    item: Some(item),
                    credentials,
                    blocked_legacy: HashSet::new(),
                    needs_retry: false,
                });
            }
        }
        Ok(Self {
            keychain,
            item,
            credentials,
            blocked_legacy: HashSet::new(),
            needs_retry: false,
        })
    }

    fn store(
        &mut self,
        name: &str,
        account_id: &str,
        kind: SecretKind,
        value: &Zeroizing<String>,
    ) -> Result<()> {
        let mut next = self.credentials.clone();
        next.entry(account_id.into())
            .or_default()
            .insert(kind, value.clone());
        self.persist(name, next)
    }

    fn persist(&mut self, name: &str, next: Credentials) -> Result<()> {
        let data = Zeroizing::new(serde_json::to_vec(&next).map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "无法编码钥匙串凭据",
                    "Could not encode the Keychain credential",
                )
                .into(),
            )
        })?);
        match &mut self.item {
            Some(item) => item.set_password(&data).map_err(|_| keychain_error())?,
            None => self.item = Some(add_item(&self.keychain, name, &data)?),
        }
        self.credentials = next;
        Ok(())
    }

    fn find_item(&self, name: &str) -> Result<Option<SecKeychainItem>> {
        let mut item = ptr::null_mut();
        // Request only the item reference so cleanup doesn't decrypt a legacy password again.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                self.keychain.as_CFTypeRef().cast(),
                SERVICE.len() as u32,
                SERVICE.as_ptr().cast(),
                name.len() as u32,
                name.as_ptr().cast(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut item,
            )
        };
        match status {
            0 if !item.is_null() => Ok(Some(unsafe {
                SecKeychainItem::wrap_under_create_rule(item)
            })),
            ITEM_NOT_FOUND => Ok(None),
            _ => Err(keychain_error()),
        }
    }
}

fn merge_credentials(target: &mut Credentials, source: Credentials) {
    for (id, entries) in source {
        target.entry(id).or_default().extend(entries);
    }
}

fn add_item(keychain: &SecKeychain, name: &str, data: &[u8]) -> Result<SecKeychainItem> {
    let length = u32::try_from(data.len()).map_err(|_| {
        CoreError::Storage(
            i18n::pick(
                "钥匙串凭据超出容量限制",
                "The credential exceeds the Keychain size limit",
            )
            .into(),
        )
    })?;
    let mut item = ptr::null_mut();
    // Keep the returned reference for updates so they don't require a second password lookup.
    let status = unsafe {
        SecKeychainAddGenericPassword(
            keychain.as_concrete_TypeRef(),
            SERVICE.len() as u32,
            SERVICE.as_ptr().cast(),
            name.len() as u32,
            name.as_ptr().cast(),
            length,
            data.as_ptr().cast(),
            &mut item,
        )
    };
    if status == 0 && !item.is_null() {
        Ok(unsafe { SecKeychainItem::wrap_under_create_rule(item) })
    } else {
        Err(keychain_error())
    }
}

fn remove_item(item: SecKeychainItem) -> Result<()> {
    match unsafe { SecKeychainItemDelete(item.as_concrete_TypeRef()) } {
        0 | ITEM_NOT_FOUND => Ok(()),
        _ => Err(keychain_error()),
    }
}

fn legacy_name(account_id: &str, kind: SecretKind) -> String {
    format!("{account_id}:{}", kind.name())
}

fn validate_account(account_id: &str) -> Result<()> {
    uuid::Uuid::parse_str(account_id).map(|_| ()).map_err(|_| {
        CoreError::InvalidInput(i18n::pick("账户 ID 无效", "Invalid account ID").into())
    })
}

fn keychain_error() -> CoreError {
    CoreError::Storage(
        i18n::pick(
            "无法访问 PipitMail 的钥匙串凭据，请解锁钥匙串或点击同步邮件重试",
            "Could not access PipitMail credentials. Unlock Keychain or select Sync Mail to retry.",
        )
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_framework::os::macos::keychain::CreateOptions;
    use std::process::Command;
    use tempfile::TempDir;

    struct TestKeychain {
        dir: TempDir,
        keychain: SecKeychain,
    }

    impl TestKeychain {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mut keychain = CreateOptions::new()
                .password("pipit-test-only")
                .create(dir.path().join("test.keychain"))
                .unwrap();
            keychain.unlock(Some("pipit-test-only")).unwrap();
            Self { dir, keychain }
        }

        fn connect(&self, profile: &str) -> OsSecretStore {
            let mut store = OsSecretStore::new(profile);
            store.keychain = Some(self.keychain.clone());
            store
        }

        fn connect_model(&self, profile: &str) -> OsSecretStore {
            let mut store = OsSecretStore::new_model(profile);
            store.keychain = Some(self.keychain.clone());
            store
        }
    }

    impl Drop for TestKeychain {
        fn drop(&mut self) {
            let _ = Command::new("/usr/bin/security")
                .arg("delete-keychain")
                .arg(self.dir.path().join("test.keychain"))
                .output();
        }
    }

    #[test]
    fn single_vault_keeps_account_and_model_entries_isolated() {
        let keychain = TestKeychain::new();
        let profile = "io.pipit.mail.test";
        let id = uuid::Uuid::new_v4().to_string();
        let store = keychain.connect(profile);
        assert_eq!(store.name, format!("{UNIFIED_VAULT_PREFIX}{profile}"));
        assert_eq!(OsSecretStore::new_model(profile).name, store.name);
        store
            .set(&id, SecretKind::MailCredential, "synthetic-mail")
            .unwrap();
        store
            .set(&id, SecretKind::ModelApiKey, "synthetic-model")
            .unwrap();
        let reopened = keychain.connect(profile);
        assert_eq!(
            reopened
                .get(&id, SecretKind::MailCredential)
                .unwrap()
                .unwrap()
                .expose(),
            "synthetic-mail"
        );
        assert_eq!(
            reopened
                .get(&id, SecretKind::ModelApiKey)
                .unwrap()
                .unwrap()
                .expose(),
            "synthetic-model"
        );
        store.delete_account(&id).unwrap();
        assert_eq!(
            keychain
                .connect_model(profile)
                .get(&id, SecretKind::ModelApiKey)
                .unwrap()
                .unwrap()
                .expose(),
            "synthetic-model"
        );
        store
            .set(&id, SecretKind::ModelApiKey, "synthetic-replacement")
            .unwrap();
        assert_eq!(
            keychain
                .connect_model(profile)
                .get(&id, SecretKind::ModelApiKey)
                .unwrap()
                .unwrap()
                .expose(),
            "synthetic-replacement"
        );
        store.delete(&id, SecretKind::ModelApiKey).unwrap();
        store.delete(&id, SecretKind::ModelApiKey).unwrap();
        assert!(keychain
            .connect_model(profile)
            .get(&id, SecretKind::ModelApiKey)
            .unwrap()
            .is_none());
    }

    #[test]
    fn merges_legacy_account_and_model_vaults_into_one_item() {
        let keychain = TestKeychain::new();
        let profile = "io.pipit.mail.test";
        let account_id = uuid::Uuid::new_v4().to_string();
        let model_id = uuid::Uuid::new_v4().to_string();
        let mut legacy_accounts = Credentials::new();
        legacy_accounts
            .entry(account_id.clone())
            .or_default()
            .insert(
                SecretKind::MailCredential,
                Zeroizing::new("synthetic-mail".into()),
            );
        let mut legacy_models = Credentials::new();
        legacy_models.entry(model_id.clone()).or_default().insert(
            SecretKind::ModelApiKey,
            Zeroizing::new("synthetic-model".into()),
        );
        for (name, credentials) in [
            (
                format!("{LEGACY_ACCOUNTS_VAULT_PREFIX}{profile}"),
                legacy_accounts,
            ),
            (
                format!("{LEGACY_MODEL_VAULT_PREFIX}{profile}"),
                legacy_models,
            ),
        ] {
            let data = serde_json::to_vec(&credentials).unwrap();
            keychain
                .keychain
                .add_generic_password(SERVICE, &name, &data)
                .unwrap();
        }

        let store = keychain.connect(profile);
        assert_eq!(
            store
                .get(&account_id, SecretKind::MailCredential)
                .unwrap()
                .unwrap()
                .expose(),
            "synthetic-mail"
        );
        assert_eq!(
            store
                .get(&model_id, SecretKind::ModelApiKey)
                .unwrap()
                .unwrap()
                .expose(),
            "synthetic-model"
        );
        store
            .with_vault(|vault| {
                assert!(vault
                    .find_item(&format!("{LEGACY_ACCOUNTS_VAULT_PREFIX}{profile}"))?
                    .is_none());
                assert!(vault
                    .find_item(&format!("{LEGACY_MODEL_VAULT_PREFIX}{profile}"))?
                    .is_none());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn model_vault_failure_is_sanitized_and_access_can_be_retried() {
        let keychain = TestKeychain::new();
        let models = keychain.connect_model("io.pipit.mail.test");
        let id = uuid::Uuid::new_v4().to_string();
        let mut item =
            add_item(&keychain.keychain, &models.name, b"synthetic-invalid-vault").unwrap();
        let error: crate::error::IpcError =
            models.get(&id, SecretKind::ModelApiKey).unwrap_err().into();
        assert!(!error.message.contains("synthetic-invalid-vault"));
        item.set_password(b"{}").unwrap();
        models.retry_access();
        models
            .set(&id, SecretKind::ModelApiKey, "synthetic-key")
            .unwrap();
        assert_eq!(
            models
                .get(&id, SecretKind::ModelApiKey)
                .unwrap()
                .unwrap()
                .expose(),
            "synthetic-key"
        );
        models.delete(&id, SecretKind::ModelApiKey).unwrap();
    }

    #[test]
    fn migrates_three_accounts_and_reuses_one_read_after_reopening() {
        let keychain = TestKeychain::new();
        let profile = "io.pipit.mail.test";
        let ids: [String; 3] = std::array::from_fn(|_| uuid::Uuid::new_v4().to_string());
        let kind = SecretKind::MailCredential;
        for id in &ids {
            keychain
                .keychain
                .add_generic_password(SERVICE, &legacy_name(id, kind), id.as_bytes())
                .unwrap();
        }

        let store = keychain.connect(profile);
        for id in &ids {
            assert_eq!(store.get(id, kind).unwrap().unwrap().expose(), id);
        }
        store
            .with_vault(|vault| {
                assert_eq!(vault.credentials.len(), 3);
                for id in &ids {
                    assert!(vault.find_item(&legacy_name(id, kind))?.is_none());
                }
                Ok(())
            })
            .unwrap();
        drop(store);

        let reopened = keychain.connect(profile);
        assert_eq!(
            reopened.get(&ids[0], kind).unwrap().unwrap().expose(),
            ids[0]
        );
        reopened.delete_account(&ids[1]).unwrap();
        assert!(keychain
            .connect(profile)
            .get(&ids[1], kind)
            .unwrap()
            .is_none());
        assert!(keychain
            .connect("io.pipit.mail.other-profile")
            .get(&ids[0], kind)
            .unwrap()
            .is_none());

        // Remove the test record after the first access to detect accidental rereads.
        let (_, item) = keychain
            .keychain
            .find_generic_password(SERVICE, &reopened.name)
            .unwrap();
        remove_item(item).unwrap();
        reopened.retry_access();
        assert_eq!(
            reopened.get(&ids[2], kind).unwrap().unwrap().expose(),
            ids[2]
        );
    }

    #[test]
    fn a_failed_migration_preserves_the_original_item() {
        let keychain = TestKeychain::new();
        let store = keychain.connect("io.pipit.mail.test");
        let id = uuid::Uuid::new_v4().to_string();
        let kind = SecretKind::MailCredential;
        assert!(store.get(&id, kind).unwrap().is_none());
        keychain
            .keychain
            .add_generic_password(SERVICE, &store.name, b"{}")
            .unwrap();
        let old_name = legacy_name(&id, kind);
        keychain
            .keychain
            .add_generic_password(SERVICE, &old_name, b"synthetic")
            .unwrap();
        assert!(store.get(&id, kind).is_err());
        let (value, _) = keychain
            .keychain
            .find_generic_password(SERVICE, &old_name)
            .unwrap();
        assert_eq!(&*value, b"synthetic");
    }
}
