use super::config::*;
use crate::{
    secrets::{Secret, SecretKind, SecretStore},
    CoreError, Result,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};
use url::Url;

const MAX_SETTINGS_BYTES: usize = 1024 * 1024;
const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct StoredProvider {
    id: String,
    name: String,
    endpoint: String,
    models: Vec<ProviderModel>,
    credential_ref: Option<String>,
}

impl StoredProvider {
    fn public(&self) -> ProviderConfig {
        ProviderConfig {
            id: self.id.clone(),
            name: self.name.clone(),
            endpoint: self.endpoint.clone(),
            models: self.models.clone(),
            has_api_key: self.credential_ref.is_some(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredSettings {
    format_version: u32,
    providers: Vec<StoredProvider>,
    translation_enabled: bool,
    summarization_enabled: bool,
    target_language: TargetLanguage,
    translation_version: String,
    summarization_version: String,
    pending_cleanup: Vec<String>,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            providers: vec![],
            translation_enabled: false,
            summarization_enabled: false,
            target_language: TargetLanguage::default(),
            translation_version: "initial".into(),
            summarization_version: "initial".into(),
            pending_cleanup: vec![],
        }
    }
}

impl StoredSettings {
    fn provider(&self, id: &str) -> Result<&StoredProvider> {
        self.providers
            .iter()
            .find(|provider| provider.id == id)
            .ok_or_else(provider_not_found)
    }

    fn public(&self) -> EmailAiSettings {
        EmailAiSettings {
            providers: self.providers.iter().map(StoredProvider::public).collect(),
            translation_enabled: self.translation_enabled,
            summarization_enabled: self.summarization_enabled,
            target_language: self.target_language,
            translation_version: self.translation_version.clone(),
            summarization_version: self.summarization_version.clone(),
            cleanup_pending: self.pending_cleanup.len(),
        }
    }

    fn active_model(&self) -> Option<(&StoredProvider, &str)> {
        self.providers.iter().find_map(|provider| {
            provider
                .models
                .iter()
                .find(|entry| entry.enabled)
                .map(|entry| (provider, entry.model.as_str()))
        })
    }

    fn destination(&self) -> Option<(&str, &str, &str, Option<&str>)> {
        self.active_model().map(|(provider, model)| {
            (
                provider.id.as_str(),
                model,
                provider.endpoint.as_str(),
                provider.credential_ref.as_deref(),
            )
        })
    }

    fn clear_model_selection(&mut self) {
        for model in self
            .providers
            .iter_mut()
            .flat_map(|provider| &mut provider.models)
        {
            model.enabled = false;
        }
    }

    fn update_features(&mut self, previous: &Self) {
        let destination = self.destination();
        let model_changed = destination != previous.destination();
        if destination.is_none() {
            self.translation_enabled = false;
            self.summarization_enabled = false;
        }
        let language_changed = self.target_language != previous.target_language;
        if self.translation_enabled != previous.translation_enabled
            || language_changed
            || (self.translation_enabled && model_changed)
        {
            self.translation_version = uuid::Uuid::new_v4().to_string();
        }
        if self.summarization_enabled != previous.summarization_enabled
            || language_changed
            || (self.summarization_enabled && model_changed)
        {
            self.summarization_version = uuid::Uuid::new_v4().to_string();
        }
    }

    fn check_action(&self, action: EmailAiAction, version: &str) -> Result<()> {
        let (enabled, current_version) = match action {
            EmailAiAction::Translate => (self.translation_enabled, &self.translation_version),
            EmailAiAction::Summarize => (self.summarization_enabled, &self.summarization_version),
        };
        if current_version != version {
            return Err(stale_error());
        }
        if !enabled {
            return Err(CoreError::InvalidInput(
                "此邮件功能已关闭，请在「AI 模型」中启用".into(),
            ));
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        if self.format_version != FORMAT_VERSION {
            return Err(storage_error());
        }
        if (self.translation_enabled || self.summarization_enabled) && self.active_model().is_none()
        {
            return Err(storage_error());
        }
        let mut ids = HashSet::new();
        let mut credentials = HashSet::new();
        let mut selected_count = 0;
        for provider in &self.providers {
            validate_id(&provider.id)?;
            if validate_provider(&provider.name, &provider.endpoint, &provider.models)?.as_str()
                != provider.endpoint
                || provider
                    .models
                    .iter()
                    .any(|entry| entry.model.trim() != entry.model)
                || !ids.insert(&provider.id)
            {
                return Err(storage_error());
            }
            let active = provider.models.iter().filter(|model| model.enabled).count();
            selected_count += active;
            if selected_count > 1 {
                return Err(storage_error());
            }
            if let Some(id) = &provider.credential_ref {
                validate_id(id)?;
                if !credentials.insert(id) {
                    return Err(storage_error());
                }
            }
        }
        for id in &self.pending_cleanup {
            validate_id(id)?;
        }
        Ok(())
    }
}

pub(super) struct PreparedModel {
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub endpoint: Url,
    pub key: Option<Secret>,
    pub language: TargetLanguage,
}

pub(super) struct SettingsStore {
    path: PathBuf,
    secrets: Arc<dyn SecretStore>,
    current: Mutex<StoredSettings>,
}

impl SettingsStore {
    pub fn open(path: PathBuf, secrets: Arc<dyn SecretStore>) -> Result<Self> {
        let current = match fs::read_to_string(&path) {
            Ok(data) if data.len() <= MAX_SETTINGS_BYTES => {
                // Serde ignores the retired provider-level flag in older files.
                // Clearing or disabling a provider in those versions already
                // cleared all its model selections.
                let settings: StoredSettings =
                    toml::from_str(&data).map_err(|_| storage_error())?;
                settings.validate().map_err(|_| storage_error())?;
                settings
            }
            Ok(_) => return Err(storage_error()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => StoredSettings::default(),
            Err(_) => return Err(storage_error()),
        };
        Ok(Self {
            path,
            secrets,
            current: Mutex::new(current),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, StoredSettings>> {
        self.current
            .lock()
            .map_err(|_| CoreError::Internal("AI 设置锁不可用".into()))
    }

    pub fn get(&self) -> Result<EmailAiSettings> {
        Ok(self.lock()?.public())
    }

    fn effective_key(
        &self,
        previous: Option<&StoredProvider>,
        draft: &ProviderDraft,
        endpoint: &Url,
    ) -> Result<Option<Secret>> {
        match &draft.credential {
            CredentialUpdate::Remove => Ok(None),
            CredentialUpdate::Replace { key } => Ok(Some(key.clone())),
            CredentialUpdate::Keep => {
                let provider = previous.ok_or_else(|| {
                    CoreError::InvalidInput("新增模型商时请选择输入 API Key 或无密钥访问".into())
                })?;
                if provider.endpoint != endpoint.as_str() {
                    return Err(CoreError::InvalidInput(
                        "接口地址已改变，请输入新 API Key 或明确选择无密钥访问".into(),
                    ));
                }
                self.read_key(provider)
            }
        }
    }

    fn read_key(&self, provider: &StoredProvider) -> Result<Option<Secret>> {
        let Some(id) = &provider.credential_ref else {
            return Ok(None);
        };
        self.secrets
            .get(id, SecretKind::ModelApiKey)
            .map_err(|_| credential_error())?
            .map(Some)
            .ok_or_else(|| {
                CoreError::Authentication(
                    "模型 API Key 已不可用，请在「AI 模型」中重新保存密钥".into(),
                )
            })
    }

    pub fn prepare_draft(&self, draft: &ProviderDraft, model: &str) -> Result<PreparedModel> {
        let endpoint = draft.validate()?;
        let model = model.trim();
        if !draft.models.iter().any(|entry| entry.model.trim() == model) {
            return Err(CoreError::InvalidInput(
                "请选择此模型商下要测试的模型".into(),
            ));
        }
        let current = self.lock()?;
        let previous = draft
            .id
            .as_deref()
            .map(|id| current.provider(id))
            .transpose()?;
        self.secrets.retry_access();
        let key = self.effective_key(previous, draft, &endpoint)?;
        Ok(PreparedModel {
            provider_id: draft.id.clone().unwrap_or_default(),
            provider_name: draft.name.trim().into(),
            model: model.into(),
            endpoint,
            key,
            language: current.target_language,
        })
    }

    pub fn save(&self, draft: ProviderDraft) -> Result<EmailAiSettings> {
        let endpoint = draft.validate()?;
        let mut current = self.lock()?;
        let previous = draft
            .id
            .as_deref()
            .map(|id| current.provider(id).cloned())
            .transpose()?;
        self.secrets.retry_access();
        // Validate destination binding before touching the file or the credential store.
        if matches!(draft.credential, CredentialUpdate::Keep) {
            self.effective_key(previous.as_ref(), &draft, &endpoint)?;
        }
        let new_ref = if let CredentialUpdate::Replace { key } = &draft.credential {
            let id = uuid::Uuid::new_v4().to_string();
            let mut staged = current.clone();
            staged.pending_cleanup.push(id.clone());
            self.commit(&mut current, staged)?;
            if self
                .secrets
                .set(&id, SecretKind::ModelApiKey, key.expose())
                .is_err()
            {
                self.cleanup(&mut current);
                return Err(credential_error());
            }
            Some(id)
        } else if matches!(draft.credential, CredentialUpdate::Keep) {
            previous
                .as_ref()
                .and_then(|provider| provider.credential_ref.clone())
        } else {
            None
        };

        let provider = StoredProvider {
            id: draft.id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            name: draft.name.trim().into(),
            endpoint: endpoint.to_string(),
            models: draft
                .models
                .into_iter()
                .map(|entry| ProviderModel {
                    model: entry.model.trim().into(),
                    enabled: entry.enabled,
                })
                .collect(),
            credential_ref: new_ref.clone(),
        };
        let mut next = current.clone();
        if provider.models.iter().any(|model| model.enabled) {
            next.clear_model_selection();
        }
        next.pending_cleanup
            .retain(|id| Some(id) != new_ref.as_ref());
        if let Some(old) = &previous {
            if old.credential_ref != new_ref {
                if let Some(id) = &old.credential_ref {
                    next.pending_cleanup.push(id.clone());
                }
            }
            let entry = next
                .providers
                .iter_mut()
                .find(|entry| entry.id == provider.id)
                .unwrap();
            *entry = provider;
        } else {
            next.providers.push(provider);
        }
        if let Err(error) = self.commit(&mut current, next) {
            self.cleanup(&mut current);
            return Err(error);
        }
        self.cleanup(&mut current);
        Ok(current.public())
    }

    pub fn delete(&self, id: &str) -> Result<EmailAiSettings> {
        validate_id(id)?;
        let mut current = self.lock()?;
        let provider = current.provider(id)?;
        let mut next = current.clone();
        if let Some(id) = &provider.credential_ref {
            next.pending_cleanup.push(id.clone());
        }
        next.providers.retain(|provider| provider.id != id);
        self.commit(&mut current, next)?;
        self.secrets.retry_access();
        self.cleanup(&mut current);
        Ok(current.public())
    }

    pub fn select_model(&self, selection: Option<(&str, &str)>) -> Result<EmailAiSettings> {
        let mut current = self.lock()?;
        let mut next = current.clone();
        next.clear_model_selection();
        if let Some((id, model)) = selection {
            let provider = next
                .providers
                .iter_mut()
                .find(|provider| provider.id == id)
                .ok_or_else(provider_not_found)?;
            let entry = provider
                .models
                .iter_mut()
                .find(|entry| entry.model == model)
                .ok_or_else(|| CoreError::NotFound("此模型已从模型商中移除".into()))?;
            entry.enabled = true;
        }
        self.commit(&mut current, next)?;
        Ok(current.public())
    }

    pub fn select(&self, selection: FeatureSelection) -> Result<EmailAiSettings> {
        let mut current = self.lock()?;
        if (selection.translation_enabled || selection.summarization_enabled)
            && current.active_model().is_none()
        {
            return Err(no_models());
        }
        let mut next = current.clone();
        next.translation_enabled = selection.translation_enabled;
        next.summarization_enabled = selection.summarization_enabled;
        next.target_language = selection.target_language;
        self.commit(&mut current, next)?;
        Ok(current.public())
    }

    pub fn retry_cleanup(&self) -> Result<EmailAiSettings> {
        let mut current = self.lock()?;
        self.secrets.retry_access();
        self.cleanup(&mut current);
        Ok(current.public())
    }

    pub fn prepare_action(&self, action: EmailAiAction, version: &str) -> Result<PreparedModel> {
        let current = self.lock()?;
        current.check_action(action, version)?;
        let (provider, model) = current.active_model().ok_or_else(no_models)?;
        self.secrets.retry_access();
        Ok(PreparedModel {
            provider_id: provider.id.clone(),
            provider_name: provider.name.clone(),
            model: model.into(),
            endpoint: normalize_endpoint(&provider.endpoint)?,
            key: self.read_key(provider)?,
            language: current.target_language,
        })
    }

    pub fn check_version(&self, action: EmailAiAction, version: &str) -> Result<()> {
        self.lock()?.check_action(action, version)
    }

    fn commit(&self, current: &mut StoredSettings, mut next: StoredSettings) -> Result<()> {
        next.update_features(current);
        write_atomic(&self.path, &next)?;
        *current = next;
        Ok(())
    }

    fn cleanup(&self, current: &mut StoredSettings) {
        let mut next = current.clone();
        next.pending_cleanup.sort();
        next.pending_cleanup.dedup();
        let active: HashSet<&str> = current
            .providers
            .iter()
            .filter_map(|provider| provider.credential_ref.as_deref())
            .collect();
        next.pending_cleanup.retain(|id| {
            !active.contains(id.as_str())
                && self.secrets.delete(id, SecretKind::ModelApiKey).is_err()
        });
        if next.pending_cleanup != current.pending_cleanup {
            // Retain the journal if its update fails: deleting an absent key is safe to retry.
            let _ = self.commit(current, next);
        }
    }
}

fn write_atomic(path: &Path, settings: &StoredSettings) -> Result<()> {
    let parent = path.parent().ok_or_else(storage_error)?;
    let temp = parent.join(format!(".email-ai.{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let data = toml::to_string_pretty(settings).map_err(|_| storage_error())?;
        if data.len() > MAX_SETTINGS_BYTES {
            return Err(CoreError::Storage(
                "AI 设置超出容量限制，请移除不再使用的模型后重试".into(),
            ));
        }
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|_| storage_error())?;
        file.write_all(data.as_bytes())
            .map_err(|_| storage_error())?;
        file.sync_all().map_err(|_| storage_error())?;
        drop(file);
        fs::rename(&temp, path).map_err(|_| storage_error())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn storage_error() -> CoreError {
    CoreError::Storage(
        "无法读取或保存 AI 模型设置，请检查配置文件格式和应用数据目录的写入权限".into(),
    )
}
fn credential_error() -> CoreError {
    CoreError::Authentication("无法访问模型凭据，请解锁系统凭据库或检查访问权限后重试".into())
}
fn provider_not_found() -> CoreError {
    CoreError::NotFound("模型商已不存在，请重新打开设置".into())
}
fn no_models() -> CoreError {
    CoreError::InvalidInput("请先在「模型配置」中选择要使用的模型".into())
}
pub(super) fn stale_error() -> CoreError {
    CoreError::InvalidInput("AI 设置已改变，请使用当前设置重新操作".into())
}
