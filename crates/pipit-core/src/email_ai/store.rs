use super::config::*;
use super::privacy::{self, PrivacyRule, PrivacyRulesSelection, PrivacySelection};
use crate::i18n;
use crate::{
    secrets::{Secret, SecretKind, SecretStore},
    CoreError, Result,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::watch;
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct StoredTranslationProvider {
    endpoint: String,
    region: String,
    credential_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredSettings {
    format_version: u32,
    #[serde(default = "default_privacy_mode")]
    privacy_mode: bool,
    #[serde(default)]
    custom_rules: Vec<PrivacyRule>,
    #[serde(default)]
    allowlist: Vec<String>,
    providers: Vec<StoredProvider>,
    #[serde(default)]
    translation_service: TranslationService,
    #[serde(default)]
    azure_translation: Option<StoredTranslationProvider>,
    #[serde(default)]
    deepl_translation: Option<StoredTranslationProvider>,
    translation_enabled: bool,
    summarization_enabled: bool,
    target_language: TargetLanguage,
    translation_version: String,
    summarization_version: String,
    pending_cleanup: Vec<String>,
    #[serde(default)]
    request_mode: RequestMode,
    #[serde(default = "default_concurrency")]
    max_concurrency: usize,
    #[serde(default)]
    auto_digest_enabled: bool,
    #[serde(default)]
    auto_digest_scope: AutoDigestScope,
    #[serde(default)]
    auto_digest_since: Option<i64>,
    #[serde(default)]
    auto_digest_error: Option<String>,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            privacy_mode: default_privacy_mode(),
            custom_rules: vec![],
            allowlist: vec![],
            providers: vec![],
            translation_service: TranslationService::AiModel,
            azure_translation: None,
            deepl_translation: None,
            translation_enabled: false,
            summarization_enabled: false,
            target_language: TargetLanguage::default(),
            translation_version: "initial".into(),
            summarization_version: "initial".into(),
            pending_cleanup: vec![],
            request_mode: RequestMode::default(),
            max_concurrency: default_concurrency(),
            auto_digest_enabled: false,
            auto_digest_scope: AutoDigestScope::default(),
            auto_digest_since: None,
            auto_digest_error: None,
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
            privacy_mode: self.privacy_mode,
            custom_rules: self.custom_rules.clone(),
            allowlist: self.allowlist.clone(),
            providers: self.providers.iter().map(StoredProvider::public).collect(),
            translation_service: self.translation_service,
            azure_translation: self
                .public_translation(TranslationService::Azure, AZURE_DEFAULT_ENDPOINT),
            deepl_translation: self
                .public_translation(TranslationService::DeepL, DEEPL_PRO_ENDPOINT),
            translation_enabled: self.translation_enabled,
            summarization_enabled: self.summarization_enabled,
            target_language: self.target_language,
            translation_version: self.translation_version.clone(),
            summarization_version: self.summarization_version.clone(),
            cleanup_pending: self.pending_cleanup.len(),
            request_mode: self.request_mode,
            max_concurrency: self.max_concurrency,
            auto_digest_enabled: self.auto_digest_enabled,
            auto_digest_scope: self.auto_digest_scope.clone(),
            auto_digest_since: self.auto_digest_since,
            auto_digest_error: self.auto_digest_error.clone(),
        }
    }

    fn public_translation(
        &self,
        service: TranslationService,
        endpoint: &str,
    ) -> TranslationProviderConfig {
        let provider = self.translation_provider(service);
        TranslationProviderConfig {
            name: service.label(),
            endpoint: provider
                .map_or(endpoint, |provider| &provider.endpoint)
                .into(),
            region: provider
                .map(|provider| provider.region.clone())
                .unwrap_or_default(),
            has_api_key: provider.is_some_and(|provider| provider.credential_ref.is_some()),
        }
    }

    fn translation_provider(
        &self,
        service: TranslationService,
    ) -> Option<&StoredTranslationProvider> {
        match service {
            TranslationService::AiModel
            | TranslationService::Microsoft
            | TranslationService::Yandex => None,
            TranslationService::Azure => self.azure_translation.as_ref(),
            TranslationService::DeepL => self.deepl_translation.as_ref(),
        }
    }

    fn translation_available(&self) -> bool {
        match self.translation_service {
            TranslationService::AiModel => self.active_model().is_some(),
            TranslationService::Microsoft | TranslationService::Yandex => true,
            service => self
                .translation_provider(service)
                .is_some_and(|provider| provider.credential_ref.is_some()),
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
        let model_available = destination.is_some();
        let translation_changed = self.translation_service != previous.translation_service
            || match self.translation_service {
                TranslationService::AiModel => model_changed,
                service => {
                    self.translation_provider(service) != previous.translation_provider(service)
                }
            };
        if !self.translation_available() {
            self.translation_enabled = false;
        }
        if !model_available {
            self.summarization_enabled = false;
        }
        if !self.summarization_enabled {
            self.auto_digest_enabled = false;
            self.auto_digest_since = None;
            self.auto_digest_error = None;
        }
        let language_changed = self.target_language != previous.target_language;
        let privacy_changed = self.privacy_mode != previous.privacy_mode
            || self.custom_rules != previous.custom_rules
            || self.allowlist != previous.allowlist;
        if self.translation_enabled != previous.translation_enabled
            || privacy_changed
            || language_changed
            || (self.translation_enabled && translation_changed)
        {
            self.translation_version = uuid::Uuid::new_v4().to_string();
        }
        if self.summarization_enabled != previous.summarization_enabled
            || privacy_changed
            || language_changed
            || (self.summarization_enabled && model_changed)
        {
            self.summarization_version = uuid::Uuid::new_v4().to_string();
        }
    }

    fn check_action(&self, action: EmailAiAction, version: &str) -> Result<()> {
        let (enabled, current_version, page) = match action {
            EmailAiAction::Translate => (
                self.translation_enabled,
                &self.translation_version,
                i18n::pick("邮件翻译", "Mail Translation"),
            ),
            EmailAiAction::Summarize => (
                self.summarization_enabled,
                &self.summarization_version,
                i18n::pick("摘要总结", "Summary"),
            ),
        };
        if current_version != version {
            return Err(stale_error());
        }
        if !enabled {
            return Err(CoreError::InvalidInput(i18n::format!(
                "此邮件功能已关闭，请在「{page}」中启用",
                "This mail feature is off. Enable it in {page}."
            )));
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        if self.format_version != FORMAT_VERSION {
            return Err(storage_error());
        }
        if (self.translation_enabled && !self.translation_available())
            || (self.summarization_enabled && self.active_model().is_none())
            || (self.auto_digest_enabled
                && (!self.summarization_enabled || self.auto_digest_since.is_none()))
            || !(2..=10).contains(&self.max_concurrency)
        {
            return Err(storage_error());
        }
        self.auto_digest_scope.validate()?;
        privacy::validate_rules(&self.custom_rules, &self.allowlist)?;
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
        if let Some(azure) = &self.azure_translation {
            if azure_endpoint(&azure.endpoint)?.as_str() != azure.endpoint
                || azure_region(&azure.region)? != azure.region
            {
                return Err(storage_error());
            }
        }
        if let Some(deepl) = &self.deepl_translation {
            if !matches!(
                deepl.endpoint.as_str(),
                DEEPL_FREE_ENDPOINT | DEEPL_PRO_ENDPOINT
            ) || !deepl.region.is_empty()
            {
                return Err(storage_error());
            }
        }
        for id in self
            .azure_translation
            .iter()
            .chain(&self.deepl_translation)
            .filter_map(|provider| provider.credential_ref.as_ref())
        {
            validate_id(id)?;
            if !credentials.insert(id) {
                return Err(storage_error());
            }
        }
        for id in &self.pending_cleanup {
            validate_id(id)?;
        }
        Ok(())
    }
}

pub(super) struct PreparedRoute {
    pub service: TranslationService,
    pub region: String,
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub endpoint: Url,
    pub key: Option<Secret>,
    pub language: TargetLanguage,
}

impl PreparedRoute {
    fn translation(
        service: TranslationService,
        region: String,
        endpoint: Url,
        key: Option<Secret>,
        language: TargetLanguage,
    ) -> Self {
        Self {
            service,
            region,
            provider_id: service.id().into(),
            provider_name: service.label().into(),
            model: service.label().into(),
            endpoint,
            key,
            language,
        }
    }
}

pub(super) struct SettingsStore {
    path: PathBuf,
    secrets: Arc<dyn SecretStore>,
    current: Mutex<StoredSettings>,
    changed: watch::Sender<()>,
}

impl SettingsStore {
    pub fn open(path: PathBuf, secrets: Arc<dyn SecretStore>) -> Result<Self> {
        let current = match fs::File::open(&path) {
            Ok(file) => {
                let mut data = String::new();
                file.take((MAX_SETTINGS_BYTES + 1) as u64)
                    .read_to_string(&mut data)
                    .map_err(|_| storage_error())?;
                if data.len() > MAX_SETTINGS_BYTES {
                    return Err(storage_error());
                }
                // Serde ignores the retired provider-level flag in older files.
                // Clearing or disabling a provider in those versions already
                // cleared all its model selections.
                let settings: StoredSettings =
                    toml::from_str(&data).map_err(|_| storage_error())?;
                settings.validate().map_err(|_| storage_error())?;
                settings
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => StoredSettings::default(),
            Err(_) => return Err(storage_error()),
        };
        Ok(Self {
            path,
            secrets,
            current: Mutex::new(current),
            changed: watch::channel(()).0,
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, StoredSettings>> {
        self.current.lock().map_err(|_| {
            CoreError::Internal(
                i18n::pick("AI 设置锁不可用", "AI settings are temporarily unavailable").into(),
            )
        })
    }

    pub fn get(&self) -> Result<EmailAiSettings> {
        Ok(self.lock()?.public())
    }

    pub fn privacy_settings(&self) -> Result<privacy::Settings> {
        let current = self.lock()?;
        Ok(privacy::Settings {
            enabled: current.privacy_mode,
            custom_rules: current.custom_rules.clone(),
            allowlist: current.allowlist.clone(),
        })
    }

    pub fn select_privacy(&self, selection: PrivacySelection) -> Result<EmailAiSettings> {
        if !selection.privacy_mode && !selection.confirmed {
            return Err(CoreError::InvalidInput(i18n::pick(
                "关闭隐私模式前，请确认敏感信息和链接将按原文发送给服务",
                "Confirm that sensitive values and links will be sent as written before disabling privacy mode",
            ).into()));
        }
        let mut current = self.lock()?;
        let mut next = current.clone();
        next.privacy_mode = selection.privacy_mode;
        self.commit(&mut current, next)?;
        Ok(current.public())
    }

    pub fn save_privacy_rules(&self, selection: PrivacyRulesSelection) -> Result<EmailAiSettings> {
        privacy::validate_rules(&selection.custom_rules, &selection.allowlist)?;
        let mut current = self.lock()?;
        let mut next = current.clone();
        next.custom_rules = selection.custom_rules;
        let mut seen = HashSet::new();
        next.allowlist = selection
            .allowlist
            .into_iter()
            .map(|value| value.trim().to_owned())
            .filter(|value| seen.insert(value.clone()))
            .collect();
        self.commit(&mut current, next)?;
        Ok(current.public())
    }

    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub fn with_auto_digest_since<T>(
        &self,
        apply: impl FnOnce(Option<i64>) -> Result<T>,
    ) -> Result<T> {
        let settings = self.lock()?;
        apply(settings.auto_digest_since)
    }

    fn effective_key(
        &self,
        previous: Option<&StoredProvider>,
        credential: &CredentialUpdate,
        endpoint: &Url,
    ) -> Result<Option<Secret>> {
        match credential {
            CredentialUpdate::Remove => Ok(None),
            CredentialUpdate::Replace { key } => Ok(Some(key.clone())),
            CredentialUpdate::Keep => {
                let provider = previous.ok_or_else(|| {
                    CoreError::InvalidInput(i18n::pick("新增模型商时请选择输入 API Key 或无密钥访问", "Enter an API key or select access without a key when adding a provider").into())
                })?;
                if provider.endpoint != endpoint.as_str() {
                    return Err(CoreError::InvalidInput(
                        i18n::pick("接口地址已改变，请输入新 API Key 或明确选择无密钥访问", "The endpoint changed. Enter a new API key or select access without a key.").into(),
                    ));
                }
                self.read_key(provider)
            }
        }
    }

    fn read_key(&self, provider: &StoredProvider) -> Result<Option<Secret>> {
        self.read_credential(
            provider.credential_ref.as_deref(),
            i18n::pick(
                "模型 API Key 已不可用，请在「模型配置」中重新保存密钥",
                "The model API key is unavailable. Save it again in Model Configuration.",
            ),
        )
    }

    fn read_credential(&self, id: Option<&str>, missing: &'static str) -> Result<Option<Secret>> {
        let Some(id) = id else {
            return Ok(None);
        };
        self.secrets
            .get(id, SecretKind::ModelApiKey)
            .map_err(|_| credential_error())?
            .map(Some)
            .ok_or_else(|| CoreError::Authentication(missing.into()))
    }

    fn read_translation_key(&self, provider: &StoredTranslationProvider) -> Result<Secret> {
        self.read_credential(
            provider.credential_ref.as_deref(),
            i18n::pick(
                "翻译 API Key 已不可用，请在「翻译服务」中重新保存密钥",
                "The translation API key is unavailable. Save it again in Mail Translation.",
            ),
        )?
        .ok_or_else(no_translation_key)
    }

    fn draft_key(
        &self,
        current: &StoredSettings,
        id: Option<&str>,
        endpoint: &Url,
        credential: &CredentialUpdate,
    ) -> Result<Option<Secret>> {
        let previous = id.map(|id| current.provider(id)).transpose()?;
        self.secrets.retry_access();
        self.effective_key(previous, credential, endpoint)
    }

    pub fn prepare_model_list(
        &self,
        id: Option<&str>,
        address: &str,
        credential: &CredentialUpdate,
    ) -> Result<(Url, Option<Secret>)> {
        credential.validate()?;
        let mut endpoint = normalize_endpoint(address)?;
        let current = self.lock()?;
        let key = self.draft_key(&current, id, &endpoint, credential)?;
        let prefix = endpoint
            .path()
            .strip_suffix("/chat/completions")
            .expect("normalized chat endpoint");
        endpoint.set_path(&format!("{prefix}/models"));
        Ok((endpoint, key))
    }

    pub fn prepare_draft(&self, draft: &ProviderDraft, model: &str) -> Result<PreparedRoute> {
        let endpoint = draft.validate()?;
        let model = model.trim();
        if !draft.models.iter().any(|entry| entry.model.trim() == model) {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请选择此模型商下要测试的模型",
                    "Select a model from this provider to test",
                )
                .into(),
            ));
        }
        let current = self.lock()?;
        let key = self.draft_key(&current, draft.id.as_deref(), &endpoint, &draft.credential)?;
        Ok(PreparedRoute {
            service: TranslationService::AiModel,
            region: String::new(),
            provider_id: draft.id.clone().unwrap_or_default(),
            provider_name: draft.name.trim().into(),
            model: model.into(),
            endpoint,
            key,
            language: current.target_language,
        })
    }

    pub fn prepare_translation_draft(
        &self,
        draft: &TranslationProviderDraft,
    ) -> Result<PreparedRoute> {
        let current = self.lock()?;
        self.secrets.retry_access();
        self.prepare_translation(&current, draft.connection()?)
    }

    fn prepare_translation(
        &self,
        current: &StoredSettings,
        connection: TranslationConnection<'_>,
    ) -> Result<PreparedRoute> {
        let TranslationConnection {
            service,
            mut endpoint,
            region,
            credential,
        } = connection;
        let key = match credential {
            CredentialUpdate::Remove => None,
            CredentialUpdate::Replace { key } => Some(key.clone()),
            CredentialUpdate::Keep => {
                let provider = current
                    .translation_provider(service)
                    .ok_or_else(no_translation_key)?;
                if service == TranslationService::Azure && provider.endpoint != endpoint.as_str() {
                    return Err(CoreError::InvalidInput(
                        i18n::pick(
                            "Azure 终结点已改变，请重新输入 API Key",
                            "The Azure endpoint changed. Re-enter the API key.",
                        )
                        .into(),
                    ));
                }
                endpoint = Url::parse(&provider.endpoint).map_err(|_| storage_error())?;
                Some(self.read_translation_key(provider)?)
            }
        };
        Ok(PreparedRoute::translation(
            service,
            region,
            endpoint,
            key,
            current.target_language,
        ))
    }

    fn stage_credential(&self, current: &mut StoredSettings, key: &Secret) -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut staged = current.clone();
        staged.pending_cleanup.push(id.clone());
        self.commit(current, staged)?;
        if self
            .secrets
            .set(&id, SecretKind::ModelApiKey, key.expose())
            .is_err()
        {
            self.cleanup(current);
            return Err(credential_error());
        }
        Ok(id)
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
            self.effective_key(previous.as_ref(), &draft.credential, &endpoint)?;
        }
        let new_ref = if let CredentialUpdate::Replace { key } = &draft.credential {
            Some(self.stage_credential(&mut current, key)?)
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

    pub fn save_translation(&self, draft: TranslationProviderDraft) -> Result<EmailAiSettings> {
        let connection = draft.connection()?;
        let credential = connection.credential;
        let mut current = self.lock()?;
        self.secrets.retry_access();
        let route = self.prepare_translation(&current, connection)?;
        let old_ref = current
            .translation_provider(route.service)
            .and_then(|provider| provider.credential_ref.clone());
        let credential_ref = match credential {
            CredentialUpdate::Keep => old_ref.clone(),
            CredentialUpdate::Replace { key } => Some(self.stage_credential(&mut current, key)?),
            CredentialUpdate::Remove => None,
        };
        let mut next = current.clone();
        next.pending_cleanup
            .retain(|id| Some(id) != credential_ref.as_ref());
        if let Some(old) = old_ref.filter(|old| Some(old) != credential_ref.as_ref()) {
            next.pending_cleanup.push(old);
        }
        let provider = Some(StoredTranslationProvider {
            endpoint: route.endpoint.to_string(),
            region: route.region,
            credential_ref,
        });
        match route.service {
            TranslationService::Azure => next.azure_translation = provider,
            TranslationService::DeepL => next.deepl_translation = provider,
            TranslationService::AiModel
            | TranslationService::Microsoft
            | TranslationService::Yandex => {
                unreachable!("translation connection is a dedicated service")
            }
        }
        let result = self.commit(&mut current, next);
        self.cleanup(&mut current);
        result?;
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
                .ok_or_else(|| {
                    CoreError::NotFound(
                        i18n::pick(
                            "此模型已从模型商中移除",
                            "This model was removed from the provider",
                        )
                        .into(),
                    )
                })?;
            entry.enabled = true;
        }
        self.commit(&mut current, next)?;
        Ok(current.public())
    }

    pub fn select(&self, selection: FeatureSelection) -> Result<EmailAiSettings> {
        let mut current = self.lock()?;
        if selection.summarization_enabled && current.active_model().is_none() {
            return Err(no_models());
        }
        if selection.translation_enabled && !current.translation_available() {
            return Err(match current.translation_service {
                TranslationService::AiModel => no_models(),
                _ => no_translation_key(),
            });
        }
        let mut next = current.clone();
        next.translation_enabled = selection.translation_enabled;
        next.summarization_enabled = selection.summarization_enabled;
        next.target_language = selection.target_language;
        self.commit(&mut current, next)?;
        Ok(current.public())
    }

    pub fn select_translation_service(
        &self,
        service: TranslationService,
    ) -> Result<EmailAiSettings> {
        let mut current = self.lock()?;
        let mut next = current.clone();
        next.translation_service = service;
        self.commit(&mut current, next)?;
        Ok(current.public())
    }

    pub fn select_scheduling(
        &self,
        selection: SchedulingSelection,
        apply_limit: impl FnOnce(usize),
    ) -> Result<EmailAiSettings> {
        if !(2..=10).contains(&selection.max_concurrency) {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "并发数必须在 2 到 10 之间",
                    "Concurrent requests must be between 2 and 10",
                )
                .into(),
            ));
        }
        let mut current = self.lock()?;
        let mut next = current.clone();
        next.request_mode = selection.request_mode;
        next.max_concurrency = selection.max_concurrency;
        self.commit(&mut current, next)?;
        apply_limit(match current.request_mode {
            RequestMode::Concurrent => current.max_concurrency,
            RequestMode::Queue => 1,
        });
        Ok(current.public())
    }

    pub fn select_auto_digest(
        &self,
        selection: AutoDigestSelection,
        now: i64,
    ) -> Result<EmailAiSettings> {
        selection.scope.validate()?;
        let mut current = self.lock()?;
        if selection.enabled && !current.summarization_enabled {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请先启用「摘要总结」并选择模型",
                    "Enable Summary and choose a model first",
                )
                .into(),
            ));
        }
        if selection.enabled && selection.scope != AutoDigestScope::NewOnly && !selection.confirmed
        {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请确认历史邮件范围及 Token 消耗",
                    "Confirm the historical mail date range and token usage",
                )
                .into(),
            ));
        }
        let mut next = current.clone();
        next.auto_digest_enabled = selection.enabled;
        next.auto_digest_scope = selection.scope;
        next.auto_digest_since = selection.enabled.then(|| {
            current
                .auto_digest_since
                .map_or(now, |previous| now.max(previous.saturating_add(1)))
        });
        next.auto_digest_error = None;
        self.commit(&mut current, next)?;
        Ok(current.public())
    }

    pub fn set_auto_digest_error(
        &self,
        since: i64,
        version: &str,
        error: Option<String>,
    ) -> Result<bool> {
        let mut current = self.lock()?;
        if current.auto_digest_since != Some(since)
            || current.summarization_version != version
            || current.auto_digest_error == error
        {
            return Ok(false);
        }
        let mut next = current.clone();
        next.auto_digest_error = error;
        self.commit(&mut current, next)?;
        Ok(true)
    }

    pub fn retry_cleanup(&self) -> Result<EmailAiSettings> {
        let mut current = self.lock()?;
        self.secrets.retry_access();
        self.cleanup(&mut current);
        Ok(current.public())
    }

    pub fn prepare_action(&self, action: EmailAiAction, version: &str) -> Result<PreparedRoute> {
        let current = self.lock()?;
        current.check_action(action, version)?;
        let service = match action {
            EmailAiAction::Translate => current.translation_service,
            EmailAiAction::Summarize => TranslationService::AiModel,
        };
        if let Some(endpoint) = service.builtin_endpoint() {
            return Ok(PreparedRoute::translation(
                service,
                String::new(),
                Url::parse(endpoint).expect("valid built-in translation endpoint"),
                None,
                current.target_language,
            ));
        }
        self.secrets.retry_access();
        if service != TranslationService::AiModel {
            let provider = current
                .translation_provider(service)
                .ok_or_else(no_translation_key)?;
            return Ok(PreparedRoute::translation(
                service,
                provider.region.clone(),
                Url::parse(&provider.endpoint).map_err(|_| storage_error())?,
                Some(self.read_translation_key(provider)?),
                current.target_language,
            ));
        }
        let (provider, model) = current.active_model().ok_or_else(no_models)?;
        Ok(PreparedRoute {
            service: TranslationService::AiModel,
            region: String::new(),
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

    pub fn with_version<T>(
        &self,
        action: EmailAiAction,
        version: &str,
        background_since: Option<i64>,
        apply: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let current = self.lock()?;
        current.check_action(action, version)?;
        if let Some(since) = background_since {
            if current.auto_digest_since != Some(since) || current.auto_digest_error.is_some() {
                return Err(CoreError::InvalidInput(
                    i18n::pick("后台自动摘要已停止", "Automatic summaries are stopped").into(),
                ));
            }
        }
        apply()
    }

    fn commit(&self, current: &mut StoredSettings, mut next: StoredSettings) -> Result<()> {
        next.update_features(current);
        write_atomic(&self.path, &next)?;
        *current = next;
        self.changed.send_replace(());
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
            .chain(
                current
                    .azure_translation
                    .iter()
                    .chain(&current.deepl_translation)
                    .filter_map(|provider| provider.credential_ref.as_deref()),
            )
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
                i18n::pick(
                    "AI 设置超出容量限制，请移除不再使用的模型后重试",
                    "AI settings exceed the size limit. Remove unused models and try again.",
                )
                .into(),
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
        i18n::pick("无法读取或保存邮件工具设置，请检查配置文件格式和应用数据目录的写入权限", "Could not read or save mail tool settings. Check the configuration file and write permissions for the app data directory.").into(),
    )
}
fn credential_error() -> CoreError {
    CoreError::Authentication(i18n::pick("无法访问模型凭据，请解锁系统凭据库或检查访问权限后重试", "Could not access model credentials. Unlock the system credential store or check its permissions, then try again.").into())
}
fn provider_not_found() -> CoreError {
    CoreError::NotFound(
        i18n::pick(
            "模型商已不存在，请重新打开设置",
            "This model provider no longer exists. Reopen Settings.",
        )
        .into(),
    )
}
fn no_models() -> CoreError {
    CoreError::InvalidInput(
        i18n::pick(
            "请先在「模型配置」中选择要使用的模型",
            "Choose a model in Model Configuration first",
        )
        .into(),
    )
}
fn no_translation_key() -> CoreError {
    CoreError::InvalidInput(
        i18n::pick(
            "请先保存所选翻译服务的 API Key",
            "Save the API key for the selected translation service first",
        )
        .into(),
    )
}
pub(super) fn stale_error() -> CoreError {
    CoreError::InvalidInput(
        i18n::pick(
            "AI 设置已改变，请使用当前设置重新操作",
            "AI settings changed. Repeat the action with the current settings.",
        )
        .into(),
    )
}
