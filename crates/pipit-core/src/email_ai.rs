use crate::i18n;
mod automatic;
mod client;
mod config;
mod date_windows;
mod digest_requests;
mod digests;
mod message;
mod privacy;
mod scheduler;
mod store;
mod summary;
mod translation;
mod workspace;

use crate::{events::CoreEvent, secrets::SecretStore, sync::MailSync, CoreError, Result};
pub use automatic::ScopePreview;
pub(crate) use automatic::{enqueue_auto_arrival, AutoDigestIntake};
use client::{ChatClient, MAX_RESPONSE_BYTES, REQUEST_TIMEOUT};
pub use config::{
    normalize_endpoint, AutoDigestScope, AutoDigestSelection, CredentialUpdate, EmailAiAction,
    EmailAiSettings, FeatureSelection, ProviderConfig, ProviderDraft, ProviderModel, RequestMode,
    SchedulingSelection, TargetLanguage, TranslationProviderConfig, TranslationProviderDraft,
    TranslationService,
};
use digest_requests::{DigestOptions, DigestRequests};
pub use digests::StoredDigest;
pub use privacy::{
    PrivacyCategory, PrivacyRule, PrivacyRuleKind, PrivacyRulesSelection, PrivacySelection,
};
use scheduler::{AiScheduler, Priority};
use serde::Serialize;
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use store::SettingsStore;
pub use summary::{DigestCategory, EmailSummary};
pub use translation::{BodyTextEdit, TranslationUpdate};
pub use workspace::{
    SummaryFilter, SummaryItem, SummaryOverviewSection, SummaryProgress, SummaryRunResult,
    SummaryWindow,
};

#[derive(Debug, Serialize)]
pub struct ConnectionTest {
    pub model: String,
    pub endpoint_host: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmailAiResult {
    pub message_id: String,
    pub action: EmailAiAction,
    pub configuration_version: String,
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub endpoint_host: String,
    #[serde(flatten)]
    pub output: EmailAiOutput,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum EmailAiOutput {
    Translation {
        translated_subject: Option<String>,
        body_edits: Vec<BodyTextEdit>,
    },
    Summary(EmailSummary),
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct RequestKey {
    message_id: String,
    action: EmailAiAction,
    version: String,
}

struct RequestGuard {
    requests: Arc<Mutex<HashSet<RequestKey>>>,
    key: RequestKey,
}
impl Drop for RequestGuard {
    fn drop(&mut self) {
        if let Ok(mut requests) = self.requests.lock() {
            requests.remove(&self.key);
        }
    }
}

#[derive(Clone)]
pub struct EmailAi {
    settings: Arc<SettingsStore>,
    client: ChatClient,
    requests: Arc<Mutex<HashSet<RequestKey>>>,
    scheduler: AiScheduler,
    digests: Arc<DigestRequests>,
    automatic: Arc<automatic::AutoDigestWorker>,
    summary_runs: Arc<workspace::SummaryRuns>,
}

impl EmailAi {
    pub fn open(path: PathBuf, secrets: Arc<dyn SecretStore>) -> Result<Self> {
        let settings = SettingsStore::open(path, secrets)?;
        let current = settings.get()?;
        Ok(Self {
            settings: Arc::new(settings),
            client: ChatClient::new(REQUEST_TIMEOUT, MAX_RESPONSE_BYTES)?,
            requests: Arc::default(),
            scheduler: AiScheduler::new(match current.request_mode {
                RequestMode::Concurrent => current.max_concurrency,
                RequestMode::Queue => 1,
            }),
            digests: Arc::default(),
            automatic: Arc::default(),
            summary_runs: Arc::default(),
        })
    }
    pub fn settings(&self) -> Result<EmailAiSettings> {
        self.settings.get()
    }
    pub fn select_privacy(&self, selection: PrivacySelection) -> Result<EmailAiSettings> {
        self.settings.select_privacy(selection)
    }
    pub fn save_privacy_rules(&self, selection: PrivacyRulesSelection) -> Result<EmailAiSettings> {
        self.settings.save_privacy_rules(selection)
    }
    pub fn save_provider(&self, draft: ProviderDraft) -> Result<EmailAiSettings> {
        self.settings.save(draft)
    }
    pub fn delete_provider(&self, id: &str) -> Result<EmailAiSettings> {
        self.settings.delete(id)
    }
    pub fn select_model(&self, selection: Option<(&str, &str)>) -> Result<EmailAiSettings> {
        self.settings.select_model(selection)
    }
    pub fn select_features(&self, selection: FeatureSelection) -> Result<EmailAiSettings> {
        self.settings.select(selection)
    }
    pub fn select_scheduling(&self, selection: SchedulingSelection) -> Result<EmailAiSettings> {
        self.settings
            .select_scheduling(selection, |limit| self.scheduler.set_limit(limit))
    }
    pub fn select_translation_service(
        &self,
        service: TranslationService,
    ) -> Result<EmailAiSettings> {
        self.settings.select_translation_service(service)
    }
    pub fn save_translation_provider(
        &self,
        draft: TranslationProviderDraft,
    ) -> Result<EmailAiSettings> {
        self.settings.save_translation(draft)
    }
    pub fn retry_cleanup(&self) -> Result<EmailAiSettings> {
        self.settings.retry_cleanup()
    }

    pub fn get_digest(&self, mail: &MailSync, message_id: &str) -> Result<Option<StoredDigest>> {
        config::validate_id(message_id)?;
        digests::get(&mail.database, message_id)
    }

    pub fn digest_count(&self, mail: &MailSync) -> Result<u64> {
        digests::count(&mail.database)
    }

    pub fn clear_digests(&self, mail: &MailSync) -> Result<usize> {
        let cleared = digests::clear(&mail.database)?;
        mail.emit(CoreEvent::EmailAiDigestCacheCleared);
        Ok(cleared)
    }

    /// Restore digest text for support/export or a schema-compatible downgrade.
    pub fn restore_digests(&self, mail: &MailSync) -> Result<usize> {
        let restored = digests::restore_cache(&mail.database)?;
        for id in &restored {
            mail.emit(CoreEvent::EmailAiDigestChanged {
                message_id: id.clone(),
            });
        }
        Ok(restored.len())
    }

    pub async fn list_models(
        &self,
        id: Option<&str>,
        address: &str,
        credential: &CredentialUpdate,
    ) -> Result<Vec<String>> {
        let (endpoint, key) = self.settings.prepare_model_list(id, address, credential)?;
        self.client.list_models(&endpoint, key.as_ref()).await
    }

    pub async fn test_connection(
        &self,
        draft: ProviderDraft,
        model: &str,
    ) -> Result<ConnectionTest> {
        let model = self.settings.prepare_draft(&draft, model)?;
        let sample = message::EmailText {
            subject: "连接测试".into(),
            body: "这是一段用于验证模型连接的固定样例，与任何邮箱或邮件无关。".into(),
        };
        let _slot = self.scheduler.acquire(Priority::ConnectionTest).await;
        let mut privacy = privacy::Context::ephemeral(self.settings.privacy_settings()?);
        self.client
            .complete(
                &model,
                "请简短回复“连接成功”。用户消息是固定连接测试样例。",
                &sample,
                &mut privacy,
            )
            .await?;
        Ok(ConnectionTest {
            model: model.model,
            endpoint_host: model.endpoint.authority().into(),
        })
    }

    pub async fn test_translation_connection(
        &self,
        draft: TranslationProviderDraft,
    ) -> Result<ConnectionTest> {
        let route = self.settings.prepare_translation_draft(&draft)?;
        let sample = if route.language == TargetLanguage::English {
            "这是一段固定的翻译连接测试。"
        } else {
            "This is a translation connection test."
        };
        let mut privacy = privacy::Context::ephemeral(self.settings.privacy_settings()?);
        self.client
            .translate_batch(&route, &[sample], &mut privacy)
            .await?;
        Ok(ConnectionTest {
            model: route.model,
            endpoint_host: route.endpoint.authority().into(),
        })
    }

    pub async fn generate(
        &self,
        mail: &Arc<MailSync>,
        message_id: &str,
        action: EmailAiAction,
        version: &str,
    ) -> Result<EmailAiResult> {
        self.generate_with_progress(mail, message_id, action, version, |_| Ok(()))
            .await
    }

    pub async fn generate_with_progress(
        &self,
        mail: &Arc<MailSync>,
        message_id: &str,
        action: EmailAiAction,
        version: &str,
        on_batch: impl FnMut(TranslationUpdate) -> Result<()>,
    ) -> Result<EmailAiResult> {
        config::validate_id(message_id)?;
        self.settings.check_version(action, version)?;
        if action == EmailAiAction::Summarize {
            return self
                .request_digest(
                    mail,
                    message_id,
                    version,
                    DigestOptions {
                        priority: Priority::Foreground,
                        fetch_missing: false,
                        inbox_only: false,
                        regenerate: true,
                        background_since: None,
                    },
                )
                .result()
                .await
                .map_err(|error| error.to_core());
        }
        let key = RequestKey {
            message_id: message_id.into(),
            action,
            version: version.into(),
        };
        let _guard = {
            let mut requests = self.requests.lock().map_err(|_| {
                CoreError::Internal(
                    i18n::pick("AI 请求锁不可用", "AI requests are temporarily unavailable").into(),
                )
            })?;
            if !requests.insert(key.clone()) {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "此邮件的 AI 操作正在进行，请等待结果",
                        "An AI request is already running for this message. Wait for it to finish.",
                    )
                    .into(),
                ));
            }
            RequestGuard {
                requests: self.requests.clone(),
                key,
            }
        };
        // Read only cached MIME. This path never downloads mail or remote resources.
        let path = mail.cached_path(message_id)?;
        let raw = mail.blobs.read_eml(&path).map_err(|_| {
            CoreError::NotFound(
                i18n::pick(
                    "无法读取本地邮件原文，请重新打开邮件后重试",
                    "Could not read the local message. Reopen it and try again.",
                )
                .into(),
            )
        })?;
        let model = self.settings.prepare_action(action, version)?;
        let mut privacy =
            privacy::Context::persistent(self.settings.privacy_settings()?, &mail.database)?;
        let TranslationUpdate {
            translated_subject,
            body_edits,
        } = translation::translate(
            &self.client,
            &self.scheduler,
            &model,
            &raw,
            &mut privacy,
            || self.settings.check_version(action, version),
            on_batch,
        )
        .await?;
        let output = EmailAiOutput::Translation {
            translated_subject,
            body_edits,
        };
        self.settings.check_version(action, version)?;
        Ok(EmailAiResult {
            message_id: message_id.into(),
            action,
            configuration_version: version.into(),
            provider_id: model.provider_id,
            provider_name: model.provider_name,
            model: model.model,
            endpoint_host: model.endpoint.authority().into(),
            output,
        })
    }
}

#[cfg(test)]
mod tests;
