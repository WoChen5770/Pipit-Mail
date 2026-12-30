use super::*;
mod privacy_feature;
mod summary_feature;
use crate::{
    error::IpcError,
    secrets::{MemorySecretStore, Secret, SecretKind, SecretStore},
    CoreError,
};
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

const SETTINGS_FILE: &str = "email-ai-providers.toml";
const SAMPLE_MODEL: &str = "sample-model";

fn member(model: &str, enabled: bool) -> ProviderModel {
    ProviderModel {
        model: model.into(),
        enabled,
    }
}

fn draft(id: Option<String>, endpoint: &str, credential: CredentialUpdate) -> ProviderDraft {
    ProviderDraft {
        id,
        name: "测试模型商".into(),
        endpoint: endpoint.into(),
        models: vec![member(SAMPLE_MODEL, true)],
        credential,
    }
}
fn key(value: &str) -> CredentialUpdate {
    CredentialUpdate::Replace {
        key: Secret::new(value.into()),
    }
}

fn azure_draft(endpoint: &str, credential: CredentialUpdate) -> TranslationProviderDraft {
    TranslationProviderDraft::Azure {
        endpoint: endpoint.into(),
        region: " EastAsia ".into(),
        credential,
    }
}
fn selection(translation_enabled: bool, summarization_enabled: bool) -> FeatureSelection {
    FeatureSelection {
        translation_enabled,
        summarization_enabled,
        target_language: TargetLanguage::SimplifiedChinese,
    }
}
fn fixture() -> (tempfile::TempDir, Arc<MemorySecretStore>, EmailAi) {
    let temp = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let ai = EmailAi::open(temp.path().join(SETTINGS_FILE), secrets.clone()).unwrap();
    (temp, secrets, ai)
}

#[test]
fn endpoints_preserve_prefix_and_normalize_once() {
    for (input, expected) in [
        (
            "https://example.com",
            "https://example.com/chat/completions",
        ),
        (
            " https://example.com/api/v1/ ",
            "https://example.com/api/v1/chat/completions",
        ),
        (
            "https://example.com/custom/chat/completions/",
            "https://example.com/custom/chat/completions",
        ),
        (
            "http://localhost:11434/v1",
            "http://localhost:11434/v1/chat/completions",
        ),
        (
            "http://127.0.0.2:8080/v1",
            "http://127.0.0.2:8080/v1/chat/completions",
        ),
        (
            "http://[::1]:1234/v1/",
            "http://[::1]:1234/v1/chat/completions",
        ),
    ] {
        let normalized = normalize_endpoint(input).unwrap();
        assert_eq!(normalized.as_str(), expected);
        assert_eq!(normalize_endpoint(normalized.as_str()).unwrap(), normalized);
    }
    for invalid in [
        "",
        "example.com",
        "https:example.com",
        "file:///tmp/test",
        "http://example.com/v1",
        "http://192.168.1.1",
        "http://localhost.example.com",
        "http://localhost.",
        "https://user:private@example.com",
        "https://@example.com",
        "https://example.com?secret=value",
        "https://example.com#fragment",
        "https://example.com:bad",
        "https://example.com/a b",
        "https://example.com\\v1",
    ] {
        assert!(normalize_endpoint(invalid).is_err(), "accepted {invalid}");
    }
}

#[test]
fn defaults_are_disabled_and_do_not_write_a_file() {
    let (temp, secrets, ai) = fixture();
    let config = ai.settings().unwrap();
    assert!(config.providers.is_empty());
    assert_eq!(config.translation_service, TranslationService::Microsoft);
    assert!(!config.translation_enabled);
    assert!(!config.summarization_enabled);
    assert_eq!(config.target_language, TargetLanguage::SimplifiedChinese);
    assert!(!temp.path().join(SETTINGS_FILE).exists());
    let enabled = ai.select_features(selection(true, false)).unwrap();
    assert!(enabled.translation_enabled);
    assert_eq!(enabled.translation_service, TranslationService::Microsoft);
    let reopened = EmailAi::open(temp.path().join(SETTINGS_FILE), secrets).unwrap();
    let restored = reopened.settings().unwrap();
    assert_eq!(restored.translation_service, TranslationService::Microsoft);
    assert!(restored.translation_enabled);
}

#[test]
fn legacy_settings_without_translation_service_keep_ai_model() {
    let (temp, secrets, ai) = fixture();
    ai.save_provider(draft(
        None,
        "https://example.com/v1",
        CredentialUpdate::Remove,
    ))
    .unwrap();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    ai.select_features(selection(true, true)).unwrap();
    let path = temp.path().join(SETTINGS_FILE);
    let mut legacy: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    legacy.as_table_mut().unwrap().remove("translation_service");
    fs::write(&path, toml::to_string_pretty(&legacy).unwrap()).unwrap();

    let reopened = EmailAi::open(path, secrets).unwrap();
    let restored = reopened.settings().unwrap();
    assert_eq!(restored.translation_service, TranslationService::AiModel);
    assert!(restored.translation_enabled && restored.summarization_enabled);
    let cleared = reopened.select_model(None).unwrap();
    assert_eq!(cleared.translation_service, TranslationService::AiModel);
    assert!(!cleared.translation_enabled && !cleared.summarization_enabled);
}

#[test]
fn clearing_or_deleting_model_preserves_builtin_translation_service() {
    let (_temp, _, ai) = fixture();
    let id = ai
        .save_provider(draft(
            None,
            "https://example.com/v1",
            CredentialUpdate::Remove,
        ))
        .unwrap()
        .providers[0]
        .id
        .clone();
    let active = ai.select_features(selection(true, true)).unwrap();
    assert_eq!(active.translation_service, TranslationService::Microsoft);
    let cleared = ai.select_model(None).unwrap();
    assert!(cleared.translation_enabled);
    assert!(!cleared.summarization_enabled);
    assert_eq!(cleared.translation_service, TranslationService::Microsoft);

    ai.select_model(Some((&id, SAMPLE_MODEL))).unwrap();
    ai.select_features(selection(true, true)).unwrap();
    let deleted = ai.delete_provider(&id).unwrap();
    assert!(deleted.translation_enabled);
    assert!(!deleted.summarization_enabled);
    assert_eq!(deleted.translation_service, TranslationService::Microsoft);
}

#[test]
fn builtin_translation_switches_and_reopens_without_model_or_key() {
    let (temp, secrets, ai) = fixture();
    ai.select_translation_service(TranslationService::Microsoft)
        .unwrap();
    let microsoft = ai.select_features(selection(true, false)).unwrap();
    let first = ai
        .settings
        .prepare_action(EmailAiAction::Translate, &microsoft.translation_version)
        .unwrap();
    assert!(microsoft.providers.is_empty() && microsoft.translation_enabled);
    assert_eq!(first.endpoint.host_str(), Some("edge.microsoft.com"));
    assert!(first.key.is_none());

    let yandex = ai
        .select_translation_service(TranslationService::Yandex)
        .unwrap();
    assert!(yandex.translation_enabled);
    assert_ne!(yandex.translation_version, microsoft.translation_version);
    assert_eq!(
        yandex.summarization_version,
        microsoft.summarization_version
    );
    assert!(ai
        .settings
        .prepare_action(EmailAiAction::Translate, &microsoft.translation_version)
        .is_err());
    let reopened = EmailAi::open(temp.path().join(SETTINGS_FILE), secrets).unwrap();
    let second = reopened
        .settings
        .prepare_action(EmailAiAction::Translate, &yandex.translation_version)
        .unwrap();
    assert_eq!(second.endpoint.host_str(), Some("translate.yandex.net"));
    assert_eq!(second.provider_id, "yandex");
    assert!(second.key.is_none());
}

#[test]
fn dedicated_translation_credentials_and_versions_are_independent() {
    let (temp, secrets, ai) = fixture();
    let azure_endpoint = "https://resource.cognitiveservices.azure.com";
    ai.select_translation_service(TranslationService::Azure)
        .unwrap();
    assert!(ai.select_features(selection(true, false)).is_err());
    let azure = ai
        .save_translation_provider(azure_draft(azure_endpoint, key("test-azure-key")))
        .unwrap();
    assert_eq!(
        azure.azure_translation.endpoint,
        format!("{azure_endpoint}/translator/text/v3.0/translate")
    );
    assert_eq!(azure.azure_translation.region, "eastasia");
    assert!(azure.azure_translation.has_api_key);
    assert!(!azure.translation_enabled);
    assert!(ai
        .save_translation_provider(azure_draft(
            "https://api.translator.azure.cn",
            CredentialUpdate::Keep
        ))
        .is_err());
    let translate_only = ai.select_features(selection(true, false)).unwrap();
    assert!(translate_only.providers.is_empty() && translate_only.translation_enabled);
    assert!(ai.select_features(selection(true, true)).is_err());
    ai.save_provider(draft(
        None,
        "https://chat.example.test",
        CredentialUpdate::Remove,
    ))
    .unwrap();
    let both = ai.select_features(selection(true, true)).unwrap();
    let deep = ai
        .save_translation_provider(TranslationProviderDraft::DeepL {
            credential: key("test-deepl-key:fx"),
        })
        .unwrap();
    assert_eq!(deep.deepl_translation.endpoint, config::DEEPL_FREE_ENDPOINT);
    assert_versions_unchanged(&both, &deep);
    let switched = ai
        .select_translation_service(TranslationService::DeepL)
        .unwrap();
    assert!(switched.translation_enabled && switched.summarization_enabled);
    assert_ne!(switched.translation_version, deep.translation_version);
    assert_eq!(switched.summarization_version, deep.summarization_version);
    assert!(ai
        .settings
        .prepare_action(EmailAiAction::Translate, &deep.translation_version)
        .is_err());
    let path = temp.path().join(SETTINGS_FILE);
    let contents = fs::read_to_string(&path).unwrap();
    let public = serde_json::to_string(&switched).unwrap();
    for secret in ["test-azure-key", "test-deepl-key"] {
        assert!(!contents.contains(secret) && !public.contains(secret));
    }
    let reopened = EmailAi::open(path, secrets).unwrap();
    let route = reopened
        .settings
        .prepare_action(EmailAiAction::Translate, &switched.translation_version)
        .unwrap();
    assert_eq!(route.service, TranslationService::DeepL);
    assert_eq!(route.key.unwrap().expose(), "test-deepl-key:fx");

    let replaced = reopened
        .save_translation_provider(TranslationProviderDraft::DeepL {
            credential: key("test-pro-key"),
        })
        .unwrap();
    assert_eq!(
        replaced.deepl_translation.endpoint,
        config::DEEPL_PRO_ENDPOINT
    );
    assert_ne!(replaced.translation_version, switched.translation_version);
    assert_eq!(
        replaced.summarization_version,
        switched.summarization_version
    );
    let removed = reopened
        .save_translation_provider(TranslationProviderDraft::DeepL {
            credential: CredentialUpdate::Remove,
        })
        .unwrap();
    assert!(removed.azure_translation.has_api_key && removed.summarization_enabled);
    assert!(!removed.deepl_translation.has_api_key && !removed.translation_enabled);
    assert_eq!(removed.cleanup_pending, 0);
    assert_eq!(
        removed.summarization_version,
        switched.summarization_version
    );
}

#[test]
fn configurations_and_selections_survive_restart_and_never_expose_keys() {
    let (temp, secrets, ai) = fixture();
    let first = ai
        .save_provider(draft(
            None,
            "https://first.example/v1",
            key("synthetic-api-key"),
        ))
        .unwrap()
        .providers[0]
        .id
        .clone();
    let mut second = draft(None, "http://127.0.0.1:1234/v1", CredentialUpdate::Remove);
    second.models.push(member("offline-model", false));
    let available = ai.save_provider(second).unwrap();
    assert!(!available.translation_enabled && !available.summarization_enabled);
    assert_eq!(
        selected_model(&available),
        Some((available.providers[1].id.as_str(), SAMPLE_MODEL))
    );
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let saved = ai.select_features(selection(true, true)).unwrap();
    let file = fs::read_to_string(temp.path().join(SETTINGS_FILE)).unwrap();
    assert!(file.contains("credential_ref"));
    assert!(!file.contains("synthetic-api-key"));
    let public = serde_json::to_string(&saved).unwrap();
    assert!(!public.contains("synthetic-api-key"));
    assert!(!public.contains("credential_ref"));
    let reopened = EmailAi::open(temp.path().join(SETTINGS_FILE), secrets).unwrap();
    let restored = reopened.settings().unwrap();
    assert_eq!(restored.providers, saved.providers);
    assert_eq!(restored.translation_version, saved.translation_version);
    assert_eq!(restored.summarization_version, saved.summarization_version);
    assert!(restored.translation_enabled && restored.summarization_enabled);
    let deleted = reopened.delete_provider(&first).unwrap();
    assert!(deleted.translation_enabled && deleted.summarization_enabled);
    assert_eq!(deleted.providers, saved.providers[1..]);
    assert_versions_unchanged(&saved, &deleted);
    assert_eq!(deleted.cleanup_pending, 0);
}

fn action_version(settings: &EmailAiSettings, action: EmailAiAction) -> &str {
    match action {
        EmailAiAction::Translate => &settings.translation_version,
        EmailAiAction::Summarize => &settings.summarization_version,
    }
}

fn assert_both_versions_changed(before: &EmailAiSettings, after: &EmailAiSettings) {
    assert_ne!(before.translation_version, after.translation_version);
    assert_ne!(before.summarization_version, after.summarization_version);
}

fn assert_versions_unchanged(before: &EmailAiSettings, after: &EmailAiSettings) {
    assert_eq!(before.translation_version, after.translation_version);
    assert_eq!(before.summarization_version, after.summarization_version);
}

// Inspect every membership flag to enforce the global single selection.
fn selected_model(settings: &EmailAiSettings) -> Option<(&str, &str)> {
    let mut selected = None;
    for provider in &settings.providers {
        for model in provider.models.iter().filter(|model| model.enabled) {
            assert!(selected.is_none(), "multiple selected models");
            selected = Some((provider.id.as_str(), model.model.as_str()));
        }
    }
    selected
}

fn assert_action_routes(
    ai: &EmailAi,
    settings: &EmailAiSettings,
    id: &str,
    model: &str,
    key: Option<&str>,
) {
    assert_eq!(selected_model(settings), Some((id, model)));
    let provider = settings
        .providers
        .iter()
        .find(|entry| entry.id == id)
        .unwrap();
    for (action, enabled, version) in [
        (
            EmailAiAction::Translate,
            settings.translation_enabled,
            &settings.translation_version,
        ),
        (
            EmailAiAction::Summarize,
            settings.summarization_enabled,
            &settings.summarization_version,
        ),
    ] {
        let route = ai.settings.prepare_action(action, version);
        if !enabled {
            assert!(matches!(route, Err(CoreError::InvalidInput(_))));
            continue;
        }
        let route = route.unwrap();
        assert_eq!(route.provider_id, id);
        assert_eq!(route.provider_name, provider.name);
        assert_eq!(route.model, model);
        assert_eq!(route.endpoint.as_str(), provider.endpoint);
        assert_eq!(route.key.as_ref().map(Secret::expose), key);
    }
}

fn assert_no_selection_rejects_features(ai: &EmailAi) {
    let before = ai.settings().unwrap();
    assert_eq!(selected_model(&before), None);
    assert!(!before.translation_enabled && !before.summarization_enabled);
    for (translate, summarize) in [(true, false), (false, true), (true, true)] {
        let mut choices = selection(translate, summarize);
        choices.target_language = TargetLanguage::French;
        assert!(matches!(
            ai.select_features(choices),
            Err(CoreError::InvalidInput(_))
        ));
    }
    assert_eq!(
        serde_json::to_value(ai.settings().unwrap()).unwrap(),
        serde_json::to_value(before).unwrap()
    );
}

#[test]
fn features_require_a_selected_model() {
    let (_temp, _, ai) = fixture();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    assert_no_selection_rejects_features(&ai);
    let mut empty = draft(None, "https://empty.example", CredentialUpdate::Remove);
    empty.models.clear();
    let saved = ai.save_provider(empty).unwrap();
    assert!(saved.providers[0].models.is_empty());
    let mut inactive_member = draft(None, "https://configured.example", CredentialUpdate::Remove);
    inactive_member.models[0].enabled = false;
    let saved = ai.save_provider(inactive_member).unwrap();
    assert_no_selection_rejects_features(&ai);

    let id = &saved.providers[1].id;
    assert!(ai.select_model(Some((id, "unknown-model"))).is_err());
    let available = ai.select_model(Some((id, SAMPLE_MODEL))).unwrap();
    assert!(!available.translation_enabled && !available.summarization_enabled);
    let translate_only = ai.select_features(selection(true, false)).unwrap();
    assert_ne!(
        translate_only.translation_version,
        available.translation_version
    );
    assert_eq!(
        translate_only.summarization_version,
        available.summarization_version
    );
    assert_eq!(
        ai.settings
            .prepare_action(
                EmailAiAction::Translate,
                &translate_only.translation_version
            )
            .unwrap()
            .provider_id,
        *id
    );
    assert!(ai
        .settings
        .prepare_action(
            EmailAiAction::Summarize,
            &translate_only.summarization_version
        )
        .is_err());
    let both = ai.select_features(selection(true, true)).unwrap();
    assert_eq!(both.translation_version, translate_only.translation_version);
    assert_ne!(
        both.summarization_version,
        translate_only.summarization_version
    );
}

#[test]
fn clearing_the_selected_model_turns_features_off_until_explicitly_reselected_and_enabled() {
    let (temp, secrets, ai) = fixture();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let endpoint = "https://example.com/v1";
    let saved = ai
        .save_provider(draft(None, endpoint, CredentialUpdate::Remove))
        .unwrap();
    let id = &saved.providers[0].id;
    let mut spare = draft(None, "https://spare.example", CredentialUpdate::Remove);
    spare.models[0].enabled = false;
    ai.save_provider(spare).unwrap();
    let active = ai.select_features(selection(true, true)).unwrap();
    let inactive = ai.select_model(None).unwrap();
    assert!(!inactive.providers[0].models[0].enabled);
    assert_both_versions_changed(&active, &inactive);
    assert_no_selection_rejects_features(&ai);
    let cleared_again = ai.select_model(None).unwrap();
    assert_versions_unchanged(&inactive, &cleared_again);

    let selected = ai.select_model(Some((id, SAMPLE_MODEL))).unwrap();
    assert!(!selected.translation_enabled && !selected.summarization_enabled);
    let active = ai.select_features(selection(true, true)).unwrap();
    let mut empty = draft(Some(id.clone()), endpoint, CredentialUpdate::Keep);
    empty.models.clear();
    let disabled = ai.save_provider(empty).unwrap();
    assert_both_versions_changed(&active, &disabled);
    let reopened = EmailAi::open(temp.path().join(SETTINGS_FILE), secrets).unwrap();
    assert_no_selection_rejects_features(&reopened);
}

#[test]
fn opening_current_settings_rejects_multiple_selections() {
    let (temp, secrets, ai) = fixture();
    let mut first = draft(None, "https://first.example", CredentialUpdate::Remove);
    first.models.push(member("other", false));
    ai.save_provider(first).unwrap();
    let mut second = draft(None, "https://second.example", CredentialUpdate::Remove);
    second.models[0].enabled = false;
    let saved = ai.save_provider(second).unwrap();
    let path = temp.path().join(SETTINGS_FILE);
    let reopened = EmailAi::open(path.clone(), secrets.clone())
        .unwrap()
        .settings()
        .unwrap();
    assert_eq!(reopened.providers, saved.providers);

    let valid: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let mut same_provider = valid.clone();
    same_provider["providers"][0]["models"][1]["enabled"] = true.into();
    let mut across_providers = valid;
    across_providers["providers"][1]["models"][0]["enabled"] = true.into();
    for (case, invalid) in [
        ("two members of one provider", same_provider),
        ("one member on each of two providers", across_providers),
    ] {
        fs::write(&path, toml::to_string_pretty(&invalid).unwrap()).unwrap();
        assert!(
            matches!(
                EmailAi::open(path.clone(), secrets.clone()),
                Err(CoreError::Storage(_))
            ),
            "{case}"
        );
    }
}

#[test]
fn legacy_provider_flags_preserve_the_selection_and_make_all_models_available() {
    let (temp, secrets, ai) = fixture();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    ai.save_provider(draft(None, "https://first.example", key("first-key")))
        .unwrap();
    let mut second = draft(None, "https://second.example", key("second-key"));
    second.models[0].enabled = false;
    ai.save_provider(second).unwrap();
    let active = ai.select_features(selection(true, true)).unwrap();
    let path = temp.path().join(SETTINGS_FILE);
    let mut legacy: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for (provider, enabled) in legacy["providers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip([true, false])
    {
        provider
            .as_table_mut()
            .unwrap()
            .insert("enabled".into(), enabled.into());
    }
    fs::write(&path, toml::to_string_pretty(&legacy).unwrap()).unwrap();

    let reopened = EmailAi::open(path.clone(), secrets.clone()).unwrap();
    let restored = reopened.settings().unwrap();
    assert_eq!(restored.providers, active.providers);
    assert_versions_unchanged(&active, &restored);
    assert!(restored.translation_enabled && restored.summarization_enabled);
    assert_action_routes(
        &reopened,
        &restored,
        &active.providers[0].id,
        SAMPLE_MODEL,
        Some("first-key"),
    );

    let second_id = &active.providers[1].id;
    let switched = reopened
        .select_model(Some((second_id, SAMPLE_MODEL)))
        .unwrap();
    assert!(switched.translation_enabled && switched.summarization_enabled);
    assert_action_routes(
        &reopened,
        &switched,
        second_id,
        SAMPLE_MODEL,
        Some("second-key"),
    );
    let persisted: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(persisted["providers"]
        .as_array()
        .unwrap()
        .iter()
        .all(|provider| provider.get("enabled").is_none()));
    let restarted = EmailAi::open(path, secrets).unwrap();
    assert_eq!(restarted.settings().unwrap().providers, switched.providers);
}

#[test]
fn a_key_stays_bound_to_the_normalized_destination() {
    let (_temp, _secrets, ai) = fixture();
    let id = ai
        .save_provider(draft(None, "https://example.com/v1", key("old-key")))
        .unwrap()
        .providers[0]
        .id
        .clone();
    ai.save_provider(draft(
        Some(id.clone()),
        "https://example.com/v1/chat/completions/",
        CredentialUpdate::Keep,
    ))
    .unwrap();
    for endpoint in ["https://other.example/v1", "https://example.com/other"] {
        let changed = draft(Some(id.clone()), endpoint, CredentialUpdate::Keep);
        assert!(ai.settings.prepare_draft(&changed, SAMPLE_MODEL).is_err());
        assert!(ai.save_provider(changed).is_err());
    }
    ai.save_provider(draft(
        Some(id.clone()),
        "https://other.example/v1",
        key("new-key"),
    ))
    .unwrap();
    let prepared = ai
        .settings
        .prepare_draft(
            &draft(
                Some(id.clone()),
                "https://other.example/v1",
                CredentialUpdate::Keep,
            ),
            SAMPLE_MODEL,
        )
        .unwrap();
    assert_eq!(prepared.key.unwrap().expose(), "new-key");
    ai.save_provider(draft(
        Some(id.clone()),
        "http://localhost:1234/v1",
        CredentialUpdate::Remove,
    ))
    .unwrap();
    assert!(!ai.settings().unwrap().providers[0].has_api_key);
    assert!(ai
        .settings
        .prepare_draft(
            &draft(Some(id), "http://localhost:1234/v1", CredentialUpdate::Keep,),
            SAMPLE_MODEL
        )
        .unwrap()
        .key
        .is_none());
}

#[derive(Default)]
struct FailingSecrets {
    inner: MemorySecretStore,
    fail_delete: AtomicBool,
    fail_set: AtomicBool,
    sabotage_commit: Mutex<Option<PathBuf>>,
}
impl SecretStore for FailingSecrets {
    fn set(&self, id: &str, kind: SecretKind, value: &str) -> crate::Result<()> {
        if self.fail_set.load(Ordering::SeqCst) {
            return Err(CoreError::Authentication("raw-secret-error".into()));
        }
        self.inner.set(id, kind, value)?;
        if let Some(path) = self.sabotage_commit.lock().unwrap().take() {
            fs::rename(&path, path.with_extension("saved")).unwrap();
            fs::create_dir(path).unwrap();
        }
        Ok(())
    }
    fn get(&self, id: &str, kind: SecretKind) -> crate::Result<Option<Secret>> {
        self.inner.get(id, kind)
    }
    fn delete(&self, id: &str, kind: SecretKind) -> crate::Result<()> {
        if self.fail_delete.load(Ordering::SeqCst) {
            return Err(CoreError::Authentication("raw-secret-error".into()));
        }
        self.inner.delete(id, kind)
    }
}

#[test]
fn cleanup_failure_is_visible_and_can_be_retried_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let secrets = Arc::new(FailingSecrets::default());
    let path = temp.path().join(SETTINGS_FILE);
    let ai = EmailAi::open(path.clone(), secrets.clone()).unwrap();
    let id = ai
        .save_provider(draft(None, "https://example.com/v1", key("retired-key")))
        .unwrap()
        .providers[0]
        .id
        .clone();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    ai.select_features(selection(true, true)).unwrap();
    secrets.fail_delete.store(true, Ordering::SeqCst);
    let saved = ai.delete_provider(&id).unwrap();
    assert_eq!(saved.cleanup_pending, 1);
    assert!(!saved.translation_enabled && !saved.summarization_enabled);
    assert_eq!(saved.translation_service, TranslationService::AiModel);
    let restarted = EmailAi::open(path, secrets.clone()).unwrap();
    assert_eq!(restarted.retry_cleanup().unwrap().cleanup_pending, 1);
    secrets.fail_delete.store(false, Ordering::SeqCst);
    assert_eq!(restarted.retry_cleanup().unwrap().cleanup_pending, 0);
    assert_eq!(restarted.retry_cleanup().unwrap().cleanup_pending, 0);
}

#[test]
fn failure_after_storing_a_new_key_preserves_the_old_route_and_key() {
    let temp = tempfile::tempdir().unwrap();
    let secrets = Arc::new(FailingSecrets::default());
    let path = temp.path().join(SETTINGS_FILE);
    let ai = EmailAi::open(path.clone(), secrets.clone()).unwrap();
    let id = ai
        .save_provider(draft(None, "https://example.com/v1", key("original-key")))
        .unwrap()
        .providers[0]
        .id
        .clone();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let original = ai.select_features(selection(true, true)).unwrap();
    *secrets.sabotage_commit.lock().unwrap() = Some(path.clone());
    let error: IpcError = ai
        .save_provider(draft(
            Some(id.clone()),
            "https://other.example/v1",
            key("replacement-key"),
        ))
        .unwrap_err()
        .into();
    assert!(!error.message.contains("key"));
    let remaining = ai.settings().unwrap();
    assert_eq!(remaining.providers, original.providers);
    assert_eq!(remaining.translation_version, original.translation_version);
    assert_eq!(
        ai.settings
            .prepare_action(EmailAiAction::Translate, &original.translation_version)
            .unwrap()
            .key
            .unwrap()
            .expose(),
        "original-key"
    );
    fs::remove_dir(&path).unwrap();
    fs::rename(path.with_extension("saved"), &path).unwrap();
    let restarted = EmailAi::open(path, secrets).unwrap();
    assert_eq!(restarted.settings().unwrap().providers, original.providers);
    assert_eq!(restarted.retry_cleanup().unwrap().cleanup_pending, 0);
}

#[test]
fn failed_native_save_and_failed_file_save_leave_settings_usable() {
    let temp = tempfile::tempdir().unwrap();
    let secrets = Arc::new(FailingSecrets::default());
    let path = temp.path().join(SETTINGS_FILE);
    let ai = EmailAi::open(path.clone(), secrets.clone()).unwrap();
    let id = ai
        .save_provider(draft(None, "https://example.com/v1", key("original-key")))
        .unwrap()
        .providers[0]
        .id
        .clone();
    secrets.fail_set.store(true, Ordering::SeqCst);
    let error: IpcError = ai
        .save_provider(draft(
            Some(id.clone()),
            "https://example.com/v1",
            key("replacement-key"),
        ))
        .unwrap_err()
        .into();
    assert!(!error.message.contains("raw-secret-error"));
    assert_eq!(
        ai.settings
            .prepare_draft(
                &draft(
                    Some(id.clone()),
                    "https://example.com/v1",
                    CredentialUpdate::Keep,
                ),
                SAMPLE_MODEL
            )
            .unwrap()
            .key
            .unwrap()
            .expose(),
        "original-key"
    );
    let original = ai.settings().unwrap();
    fs::rename(&path, path.with_extension("saved")).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(ai.delete_provider(&id).is_err());
    assert_eq!(ai.settings().unwrap().providers, original.providers);
}

#[test]
fn language_and_shared_model_changes_invalidate_both_actions() {
    let (_temp, _, ai) = fixture();
    let id = ai
        .save_provider(draft(
            None,
            "https://example.com/v1",
            CredentialUpdate::Remove,
        ))
        .unwrap()
        .providers[0]
        .id
        .clone();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let first = ai.select_features(selection(true, true)).unwrap();
    let mut choices = selection(true, true);
    choices.target_language = TargetLanguage::English;
    let second = ai.select_features(choices).unwrap();
    assert_both_versions_changed(&first, &second);
    assert!(ai
        .settings
        .prepare_action(EmailAiAction::Translate, &first.translation_version)
        .is_err());
    assert!(ai
        .settings
        .prepare_action(EmailAiAction::Summarize, &first.summarization_version)
        .is_err());
    let third = ai
        .save_provider(draft(
            Some(id),
            "https://example.com/v1",
            key("updated-key"),
        ))
        .unwrap();
    assert_both_versions_changed(&second, &third);
    let changed_endpoint = ai
        .save_provider(draft(
            Some(third.providers[0].id.clone()),
            "https://other.example/v1",
            CredentialUpdate::Remove,
        ))
        .unwrap();
    assert_both_versions_changed(&third, &changed_endpoint);
}

#[test]
fn a_model_selection_switches_within_and_across_providers_in_one_update() {
    let (_temp, _, ai) = fixture();
    let mut first = draft(None, "https://first.example/v1", CredentialUpdate::Remove);
    first.models.push(member("first-large", false));
    let first_id = ai.save_provider(first).unwrap().providers[0].id.clone();
    let mut second = draft(None, "https://second.example/v1", key("second-key"));
    second.models = vec![member(SAMPLE_MODEL, false), member("second-large", false)];
    let second_id = ai.save_provider(second).unwrap().providers[1].id.clone();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let mut current = ai.select_features(selection(true, true)).unwrap();
    assert_action_routes(&ai, &current, &first_id, SAMPLE_MODEL, None);

    for (id, model, expected_key) in [
        (&second_id, SAMPLE_MODEL, Some("second-key")),
        (&second_id, "second-large", Some("second-key")),
        (&first_id, "first-large", None),
    ] {
        let switched = ai.select_model(Some((id, model))).unwrap();
        assert!(switched.translation_enabled && switched.summarization_enabled);
        assert_both_versions_changed(&current, &switched);
        assert_action_routes(&ai, &switched, id, model, expected_key);
        current = switched;
    }

    assert!(matches!(
        ai.select_model(Some((&second_id, "unknown-model"))),
        Err(CoreError::NotFound(_))
    ));
    assert_eq!(
        serde_json::to_value(ai.settings().unwrap()).unwrap(),
        serde_json::to_value(&current).unwrap()
    );
}

#[test]
fn an_editor_save_switches_the_selection_or_preserves_another_providers_choice() {
    let (_temp, _, ai) = fixture();
    let first_endpoint = "https://first.example/v1";
    let second_endpoint = "https://second.example/v1";
    let first_id = ai
        .save_provider(draft(None, first_endpoint, key("first-key")))
        .unwrap()
        .providers[0]
        .id
        .clone();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let initial = ai.select_features(selection(false, true)).unwrap();
    let mut second = draft(None, second_endpoint, key("second-key"));
    second.models[0].enabled = false;
    let unselected = ai.save_provider(second).unwrap();
    let second_id = &unselected.providers[1].id;
    assert_versions_unchanged(&initial, &unselected);
    assert_action_routes(&ai, &unselected, &first_id, SAMPLE_MODEL, Some("first-key"));

    let mut edit = draft(
        Some(second_id.clone()),
        second_endpoint,
        CredentialUpdate::Keep,
    );
    edit.models = vec![member(SAMPLE_MODEL, false), member("editor-choice", true)];
    let switched = ai.save_provider(edit).unwrap();
    assert!(!switched.translation_enabled && switched.summarization_enabled);
    assert_ne!(
        initial.summarization_version,
        switched.summarization_version
    );
    assert_action_routes(
        &ai,
        &switched,
        second_id,
        "editor-choice",
        Some("second-key"),
    );

    let mut unrelated = draft(
        Some(first_id.clone()),
        first_endpoint,
        CredentialUpdate::Keep,
    );
    unrelated.models[0].enabled = false;
    let saved = ai.save_provider(unrelated).unwrap();
    assert_versions_unchanged(&switched, &saved);
    assert_action_routes(&ai, &saved, second_id, "editor-choice", Some("second-key"));

    let mut clear_selected = draft(
        Some(second_id.clone()),
        second_endpoint,
        CredentialUpdate::Keep,
    );
    clear_selected.models = vec![member(SAMPLE_MODEL, false), member("editor-choice", false)];
    let cleared = ai.save_provider(clear_selected).unwrap();
    assert_ne!(
        cleared.summarization_version,
        switched.summarization_version
    );
    assert_no_selection_rejects_features(&ai);
}

#[test]
fn a_draft_with_two_selected_models_is_rejected_before_committing_settings_or_credentials() {
    let (temp, _, ai) = fixture();
    let endpoint = "https://service.example/v1";
    let saved = ai
        .save_provider(draft(None, endpoint, key("original-key")))
        .unwrap();
    let id = &saved.providers[0].id;
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let active = ai.select_features(selection(true, true)).unwrap();
    let path = temp.path().join(SETTINGS_FILE);
    let original_file = fs::read(&path).unwrap();
    let mut invalid = draft(Some(id.clone()), endpoint, key("replacement-key"));
    invalid.models.push(member("other", true));
    assert!(matches!(
        ai.save_provider(invalid),
        Err(CoreError::InvalidInput(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), original_file);
    let current = ai.settings().unwrap();
    assert_eq!(
        serde_json::to_value(&current).unwrap(),
        serde_json::to_value(&active).unwrap()
    );
    assert_action_routes(&ai, &current, id, SAMPLE_MODEL, Some("original-key"));
}

#[test]
fn concurrent_saves_are_serialized_without_losing_providers() {
    let temp = tempfile::tempdir().unwrap();
    let ai = Arc::new(
        EmailAi::open(
            temp.path().join(SETTINGS_FILE),
            Arc::new(MemorySecretStore::default()),
        )
        .unwrap(),
    );
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let ai = ai.clone();
            std::thread::spawn(move || {
                ai.save_provider(draft(
                    None,
                    "https://example.com/v1",
                    CredentialUpdate::Remove,
                ))
                .unwrap()
            })
        })
        .collect();
    for worker in workers {
        let snapshot = worker.join().unwrap();
        assert!(selected_model(&snapshot).is_some());
    }
    let saved = ai.settings().unwrap();
    assert_eq!(saved.providers.len(), 8);
    assert!(selected_model(&saved).is_some());
}

#[test]
fn invalid_fields_and_secret_debug_are_sanitized() {
    let (_temp, _, ai) = fixture();
    let mut invalid = draft(None, "https://example.com/v1", key("private-key"));
    invalid.name.clear();
    assert!(ai.save_provider(invalid).is_err());
    let mut invalid = draft(None, "https://example.com/v1", CredentialUpdate::Remove);
    invalid.models[0].model = "  ".into();
    assert!(ai.save_provider(invalid).is_err());
    let mut duplicate = draft(None, "https://example.com/v1", CredentialUpdate::Remove);
    duplicate.models.push(member(SAMPLE_MODEL, false));
    assert!(ai.save_provider(duplicate).is_err());
    let invalid = draft(None, "https://example.com/v1", key("private\r\nkey"));
    assert!(!format!("{invalid:?}").contains("private"));
    let error: IpcError = ai.save_provider(invalid).unwrap_err().into();
    assert!(!error.message.contains("private"));
}

#[test]
fn email_input_prefers_plain_text_and_excludes_attachments_and_address_headers() {
    let raw = b"Subject: Original subject\r\nFrom: private-sender@example.test\r\nTo: private-recipient@example.test\r\nContent-Type: multipart/mixed; boundary=outer\r\n\r\n--outer\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=secret.txt\r\n\r\nattachment-private-content\r\n--outer\r\nContent-Type: multipart/alternative; boundary=inner\r\n\r\n--inner\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nOriginal body\r\n--inner\r\nContent-Type: text/html\r\n\r\n<p>Alternative HTML</p>\r\n--inner--\r\n--outer\r\nContent-Type: text/plain\r\nContent-ID: <resource>\r\nContent-Disposition: inline; filename=resource.txt\r\n\r\ninline-private-content\r\n--outer--\r\n";
    let (email, _) = message::extract_email(raw).unwrap();
    assert_eq!(email.subject, "Original subject");
    assert_eq!(email.body, "Original body");
    let payload = serde_json::to_string(&email).unwrap();
    for excluded in [
        "private-sender",
        "private-recipient",
        "attachment-private",
        "inline-private",
        "Alternative HTML",
        "Content-Type",
    ] {
        assert!(!payload.contains(excluded));
    }
}

#[test]
fn html_only_input_is_cleaned_locally_and_blank_body_is_rejected() {
    let raw = b"Subject: HTML\r\nContent-Type: text/html; charset=utf-8\r\nContent-ID: <body>\r\n\r\n<p>First paragraph</p><script>private-script</script><style>private-style</style><p>Second paragraph<img src='https://tracker.example/private-image'></p>";
    let (email, _) = message::extract_email(raw).unwrap();
    assert!(email.body.contains("First paragraph") && email.body.contains("Second paragraph"));
    for excluded in [
        "<p>",
        "private-script",
        "private-style",
        "private-image",
        "tracker.example",
    ] {
        assert!(!email.body.contains(excluded));
    }
    assert!(message::extract_email(b"Subject: Empty\r\n\r\n \r\n\t").is_err());
    assert!(message::extract_email(b"Subject: Attachment\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=file.txt\r\n\r\nOnly attachment").is_err());
}

#[test]
fn summary_uses_all_text_at_the_limit_and_shortens_longer_unicode_text() {
    let allowed = format!(
        "Subject: A\r\nContent-Type: text/plain\r\n\r\n{}",
        "x".repeat(message::MAX_INPUT_BYTES - 1)
    );
    let (email, _) = message::extract_email(allowed.as_bytes()).unwrap();
    assert!(summary::excerpt_for_model(&email).unwrap().is_none());

    let utf8 = format!(
        "Subject: A\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}",
        "中".repeat(message::MAX_INPUT_BYTES / 3 + 1)
    );
    let (email, _) = message::extract_email(utf8.as_bytes()).unwrap();
    let excerpt = summary::excerpt_for_model(&email).unwrap().unwrap();
    assert!(excerpt.body.len() + excerpt.subject.len() <= message::MAX_INPUT_BYTES);
    assert!(excerpt.body.starts_with('中') && excerpt.body.ends_with('中'));
    assert!(!excerpt.body.contains('\u{fffd}'));
}

#[test]
fn related_resources_and_nested_attachments_are_not_selected_as_the_body() {
    let raw = concat!(
        "Subject: Project\r\nContent-Type: multipart/mixed; boundary=outer\r\n\r\n",
        "--outer\r\nContent-Type: multipart/mixed; boundary=file\r\n",
        "Content-Disposition: attachment; filename=parts.mime\r\n\r\n",
        "--file\r\nContent-Type: text/plain\r\n\r\nNested attachment text\r\n--file--\r\n",
        "--outer\r\nContent-Type: multipart/related; boundary=related; start=\"<mail-body>\"\r\n\r\n",
        "--related\r\nContent-Type: text/plain\r\nContent-ID: <resource>\r\n\r\nInline resource text\r\n",
        "--related\r\nContent-Type: text/html\r\nContent-ID: <mail-body>\r\n\r\n<p>Actual message</p>\r\n",
        "--related--\r\n--outer--\r\n",
    );
    assert_eq!(
        message::extract_email(raw.as_bytes()).unwrap().0.body,
        "Actual message"
    );
}

use std::{
    future::{ready, Future},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
};

struct CapturedRequest {
    method: String,
    path: String,
    headers: String,
    body: serde_json::Value,
}
impl CapturedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(field, _)| field.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    }
}
fn completion(text: &str) -> String {
    serde_json::json!({ "choices": [{ "message": { "content": text }, "finish_reason": "stop" }] })
        .to_string()
}

async fn read_mock_request(socket: &mut TcpStream) -> CapturedRequest {
    let mut bytes = Vec::new();
    let (header_end, length) = loop {
        let mut buffer = [0u8; 4096];
        let count = socket.read(&mut buffer).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&buffer[..count]);
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..index]);
            let length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or_default();
            break (index + 4, length);
        }
    };
    while bytes.len() < header_end + length {
        let mut buffer = [0u8; 4096];
        let count = socket.read(&mut buffer).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&buffer[..count]);
    }
    let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
    let raw = &bytes[header_end..header_end + length];
    let body = if raw.is_empty() {
        serde_json::Value::Null
    } else if headers.contains("application/x-www-form-urlencoded") {
        serde_json::to_value(url::form_urlencoded::parse(raw).collect::<Vec<_>>()).unwrap()
    } else {
        serde_json::from_slice(raw).unwrap()
    };
    let mut request_line = headers.lines().next().unwrap().split_whitespace();
    CapturedRequest {
        method: request_line.next().unwrap().to_owned(),
        path: request_line.next().unwrap().to_owned(),
        headers,
        body,
    }
}

async fn mock_service(
    status: &str,
    body: String,
    extra: &str,
    respond_after: impl Future<Output = ()> + Send + 'static,
    with_length: bool,
) -> (
    String,
    oneshot::Receiver<CapturedRequest>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (captured, receiver) = oneshot::channel();
    let status = status.to_owned();
    let extra = extra.to_owned();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_mock_request(&mut socket).await;
        let _ = captured.send(request);
        respond_after.await;
        let length = if with_length {
            format!("Content-Length: {}\r\n", body.len())
        } else {
            String::new()
        };
        let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{length}{extra}Connection: close\r\n\r\n{body}");
        let _ = socket.write_all(response.as_bytes()).await;
    });
    (format!("http://{address}/custom/v1"), receiver, server)
}

#[tokio::test]
async fn lists_models_at_the_provider_prefix_with_the_effective_credential() {
    let (_temp, _, ai) = fixture();
    let response = serde_json::json!({
        "data": [
            { "id": "zeta", "object": "model" },
            { "id": "alpha" },
            { "id": "alpha" },
            { "id": " " },
            { "id": "x".repeat(257) }
        ]
    });
    let (endpoint, mut request, server) =
        mock_service("200 OK", response.to_string(), "", ready(()), true).await;
    let saved = ai
        .save_provider(draft(
            None,
            &format!("{endpoint}/chat/completions/"),
            key("saved-list-key"),
        ))
        .unwrap();
    let id = Some(saved.providers[0].id.as_str());
    assert!(matches!(
        ai.list_models(id, &format!("{endpoint}/other"), &CredentialUpdate::Keep)
            .await,
        Err(CoreError::InvalidInput(_))
    ));
    assert!(matches!(
        request.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    assert_eq!(
        ai.list_models(id, &endpoint, &CredentialUpdate::Keep)
            .await
            .unwrap(),
        ["alpha", "zeta"]
    );
    let request = request.await.unwrap();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/custom/v1/models");
    assert_eq!(
        request.header("authorization"),
        Some("Bearer saved-list-key")
    );
    assert!(request.body.is_null());
    server.await.unwrap();

    for (credential, header) in [
        (key("unsaved-list-key"), Some("Bearer unsaved-list-key")),
        (CredentialUpdate::Remove, None),
    ] {
        let (endpoint, request, server) =
            mock_service("200 OK", r#"{"data":[]}"#.into(), "", ready(()), true).await;
        assert!(ai
            .list_models(None, &endpoint, &credential)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(request.await.unwrap().header("authorization"), header);
        server.await.unwrap();
    }
    assert_eq!(
        serde_json::to_value(ai.settings().unwrap()).unwrap(),
        serde_json::to_value(saved).unwrap()
    );
}

#[tokio::test]
async fn model_list_errors_do_not_expose_provider_response_bodies() {
    let (_temp, _, ai) = fixture();
    for (status, code) in [
        ("404 Not Found", "invalid_input"),
        ("401 Unauthorized", "authentication"),
        ("200 OK", "network"),
    ] {
        let (endpoint, _, server) =
            mock_service(status, "private-provider-error".into(), "", ready(()), true).await;
        let error: IpcError = ai
            .list_models(None, &endpoint, &CredentialUpdate::Remove)
            .await
            .unwrap_err()
            .into();
        assert_eq!(error.code, code);
        assert!(!error.message.contains("private-provider-error"));
        server.await.unwrap();
    }
}

#[tokio::test]
async fn microsoft_builtin_posts_ordered_plain_fragments_without_credentials() {
    let (_temp, _, ai) = fixture();
    ai.select_translation_service(TranslationService::Microsoft)
        .unwrap();
    let mut features = selection(true, false);
    features.target_language = TargetLanguage::TraditionalChinese;
    let settings = ai.select_features(features).unwrap();
    let mut route = ai
        .settings
        .prepare_action(EmailAiAction::Translate, &settings.translation_version)
        .unwrap();
    let (endpoint, request, server) = mock_service(
        "200 OK",
        serde_json::json!([
            {"translations": [{"text": "週一開會"}]},
            {"translations": [{"text": "請回覆這封郵件"}]},
        ])
        .to_string(),
        "",
        ready(()),
        true,
    )
    .await;
    route.endpoint = url::Url::parse(&endpoint).unwrap();
    let pieces = ["会議は月曜日です。", "Please reply to this email."];
    assert_eq!(
        ai.client
            .translate_batch(
                &route,
                &pieces,
                &mut privacy::Context::ephemeral(ai.settings.privacy_settings().unwrap())
            )
            .await
            .unwrap(),
        ["週一開會", "請回覆這封郵件"]
    );
    let request = request.await.unwrap();
    assert_eq!(
        request.path,
        "/custom/v1?isEnterpriseClient=false&to=zh-Hant&textType=plain"
    );
    assert_eq!(request.body, serde_json::json!(pieces));
    assert_eq!(
        request.header("User-Agent"),
        Some(concat!("PipitMail/", env!("CARGO_PKG_VERSION")))
    );
    assert!(request.header("Authorization").is_none());
    assert!(request.header("Ocp-Apim-Subscription-Key").is_none());
    server.await.unwrap();
}

#[tokio::test]
async fn yandex_groups_languages_and_restores_input_order_in_traditional_chinese() {
    const ENGLISH: &str = "Please confirm the shipping address before Friday. Reply to this message with the delivery details.";
    const JAPANESE: &str = "次の会議は月曜日に始まります。";
    let (_temp, _, ai) = fixture();
    ai.select_translation_service(TranslationService::Yandex)
        .unwrap();
    let mut features = selection(true, false);
    features.target_language = TargetLanguage::TraditionalChinese;
    let settings = ai.select_features(features).unwrap();
    let mut route = ai
        .settings
        .prepare_action(EmailAiAction::Translate, &settings.translation_version)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    route.endpoint = url::Url::parse(&format!(
        "http://{}/translate",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_mock_request(&mut socket).await;
            assert!(request.path.contains("&lang=zh&format=plain"));
            assert_eq!(
                request.header("User-Agent"),
                Some(concat!("PipitMail/", env!("CARGO_PKG_VERSION")))
            );
            assert!(request.header("Authorization").is_none());
            let translations = if request.body == serde_json::json!([["text", JAPANESE]]) {
                vec!["会议将于星期一开始。"]
            } else {
                assert_eq!(
                    request.body,
                    serde_json::json!([["text", ENGLISH], ["text", ENGLISH]])
                );
                vec!["请确认发货安排。", "请确认第二项发货安排。"]
            };
            let body = serde_json::json!({"code": 200, "text": translations}).to_string();
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
    });
    let translations = ai
        .client
        .translate_batch(
            &route,
            &[ENGLISH, JAPANESE, ENGLISH],
            &mut privacy::Context::ephemeral(ai.settings.privacy_settings().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        translations,
        [
            "請確認發貨安排。",
            "會議將於星期一開始。",
            "請確認第二項發貨安排。"
        ]
    );
    server.await.unwrap();
}

#[tokio::test]
#[ignore = "requires access to the two public browser translation services"]
async fn live_builtin_mail_translation() {
    let raw = concat!(
        "Subject: Project update\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
        "<p>Please confirm the shipping address before Friday.</p>",
        "<p>次の会議は月曜日に始まります。</p>",
    );
    let (_mail_temp, mail, id) = cached_mail(raw.as_bytes());
    for service in [TranslationService::Microsoft, TranslationService::Yandex] {
        let (_temp, _, ai) = fixture();
        ai.select_translation_service(service).unwrap();
        let settings = ai.select_features(selection(true, false)).unwrap();
        let result = ai
            .generate(
                &mail,
                &id,
                EmailAiAction::Translate,
                &settings.translation_version,
            )
            .await
            .unwrap_or_else(|error| panic!("{}: {error}", service.label()));
        assert_eq!(result.provider_id, service.id());
        let EmailAiOutput::Translation {
            translated_subject,
            body_edits,
        } = result.output
        else {
            panic!("expected translation");
        };
        assert!(translated_subject.is_some_and(|text| text != "Project update"));
        assert_eq!(body_edits.len(), 2);
        assert!(body_edits.iter().all(|edit| edit.text != edit.source));
    }
}

#[tokio::test]
async fn azure_translates_cached_mail_fragments_without_a_chat_model() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id) = cached_mail(b"Subject: Original subject\r\nFrom: excluded@example.test\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p><a href='https://private.example/path'>Open details</a></p>");
    let (endpoint, request, server) = mock_service(
        "200 OK",
        serde_json::json!([
            {"translations": [{"text": "譯文主旨"}]},
            {"translations": [{"text": "<b>開啟詳情</b>"}]},
        ])
        .to_string(),
        "",
        ready(()),
        true,
    )
    .await;
    ai.save_translation_provider(azure_draft(&endpoint, key("azure-test-key")))
        .unwrap();
    ai.select_translation_service(TranslationService::Azure)
        .unwrap();
    let mut features = selection(true, false);
    features.target_language = TargetLanguage::TraditionalChinese;
    let active = ai.select_features(features).unwrap();
    let mut updates = Vec::new();
    let result = ai
        .generate_with_progress(
            &mail,
            &id,
            EmailAiAction::Translate,
            &active.translation_version,
            |update| {
                updates.push(update);
                Ok(())
            },
        )
        .await
        .unwrap();
    assert_eq!(result.provider_id, "azure");
    assert_eq!(result.model, "Azure Translator");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].translated_subject.as_deref(), Some("譯文主旨"));
    assert_eq!(updates[0].body_edits[0].source, "Open details");
    assert_eq!(updates[0].body_edits[0].text, "<b>開啟詳情</b>");
    let captured = request.await.unwrap();
    assert_eq!(
        captured.path,
        "/custom/v1/translate?api-version=3.0&to=zh-Hant&textType=plain"
    );
    assert_eq!(
        captured.header("Ocp-Apim-Subscription-Key"),
        Some("azure-test-key")
    );
    assert_eq!(
        captured.header("Ocp-Apim-Subscription-Region"),
        Some("eastasia")
    );
    assert_eq!(
        captured.body,
        serde_json::json!([{"Text": "Original subject"}, {"Text": "Open details"}])
    );
    server.await.unwrap();
}

#[tokio::test]
async fn translation_connection_test_uses_a_sample_and_preserves_saved_state() {
    let (_temp, _, ai) = fixture();
    let (endpoint, request, server) = mock_service(
        "200 OK",
        serde_json::json!([{"translations": [{"text": "连接测试"}]}]).to_string(),
        "",
        ready(()),
        true,
    )
    .await;
    let before = ai.settings().unwrap();
    let test = ai
        .test_translation_connection(azure_draft(&endpoint, key("draft-key")))
        .await
        .unwrap();
    assert_eq!(test.model, "Azure Translator");
    let captured = request.await.unwrap();
    assert_eq!(
        captured.body,
        serde_json::json!([{"Text": "This is a translation connection test."}])
    );
    assert_eq!(
        captured.header("Ocp-Apim-Subscription-Key"),
        Some("draft-key")
    );
    assert_eq!(
        serde_json::to_value(ai.settings().unwrap()).unwrap(),
        serde_json::to_value(before).unwrap()
    );
    server.await.unwrap();
}

#[tokio::test]
async fn deepl_uses_native_batch_format_and_rejects_missing_fragments() {
    let (_temp, _, ai) = fixture();
    let mut route = ai
        .settings
        .prepare_translation_draft(&TranslationProviderDraft::DeepL {
            credential: key("deepl-test-key:fx"),
        })
        .unwrap();
    assert_eq!(route.endpoint.as_str(), config::DEEPL_FREE_ENDPOINT);
    let pieces = ["Reference 123", "Please reply by Friday."];
    let replies = [
        serde_json::json!({"translations": [{"text": "编号123"}, {"text": "请在星期五之前回复。"}]}),
        serde_json::json!({"translations": [{"text": "编号123"}]}),
    ];
    for (index, reply) in replies.into_iter().enumerate() {
        let (endpoint, request, server) =
            mock_service("200 OK", reply.to_string(), "", ready(()), true).await;
        // Keep the request format and credentials while routing transport to the local fixture.
        route.endpoint = url::Url::parse(&endpoint).unwrap();
        route.endpoint.set_path("/v2/translate");
        let received = ai
            .client
            .translate_batch(
                &route,
                &pieces,
                &mut privacy::Context::ephemeral(ai.settings.privacy_settings().unwrap()),
            )
            .await;
        if index == 0 {
            assert_eq!(received.unwrap(), ["编号123", "请在星期五之前回复。"]);
        } else {
            assert!(matches!(received, Err(CoreError::Network(_))));
        }
        let captured = request.await.unwrap();
        assert_eq!(captured.path, "/v2/translate");
        assert_eq!(
            captured.header("Authorization"),
            Some("DeepL-Auth-Key deepl-test-key:fx")
        );
        assert_eq!(
            captured.body,
            serde_json::json!({"text": pieces, "target_lang": "ZH-HANS"})
        );
        server.await.unwrap();
    }
}

#[tokio::test]
async fn translation_uses_one_provider_model_and_key_for_every_batch() {
    let (_temp, _, ai) = fixture();
    let mut raw =
        String::from("Subject: Project\r\nContent-Type: text/html; charset=utf-8\r\n\r\n");
    for i in 0..30 {
        raw.push_str(&format!("<p style='color:blue'>Paragraph {i}</p>"));
    }
    let (_mail_temp, mail, id) = cached_mail(raw.as_bytes());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut first = draft(
        None,
        &format!("http://{address}/first/v1"),
        key("first-key"),
    );
    first.name = "First".into();
    first.models.push(member("first-large", false));
    ai.save_provider(first).unwrap();
    let selected_host = format!("localhost:{}", address.port());
    let mut second = draft(
        None,
        &format!("http://{selected_host}/second/v1"),
        key("second-key"),
    );
    second.name = "Second".into();
    second.models = vec![
        member(SAMPLE_MODEL, false),
        member("second-large", true),
        member("disabled", false),
    ];
    let selected_id = ai.save_provider(second).unwrap().providers[1].id.clone();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let config = ai.select_features(selection(true, false)).unwrap();
    let (release_second, second_gate) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut batches = Vec::new();
        for gate in [None, Some(second_gate)] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_mock_request(&mut socket).await;
            let pieces: Vec<String> =
                serde_json::from_str(request.body["messages"][1]["content"].as_str().unwrap())
                    .unwrap();
            assert!(pieces.iter().all(|piece| !piece.contains("style=")));
            let result: Vec<_> = pieces.iter().map(|piece| format!("译 {piece}")).collect();
            let response = completion(&serde_json::to_string(&result).unwrap());
            if let Some(gate) = gate {
                gate.await.unwrap();
            }
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes()).await.unwrap();
            batches.push((pieces.len(), request));
        }
        batches
    });
    let (progress, mut updates) = mpsc::unbounded_channel();
    let generate = ai.generate_with_progress(
        &mail,
        &id,
        EmailAiAction::Translate,
        &config.translation_version,
        |update| {
            progress.send(update).unwrap();
            Ok(())
        },
    );
    let inspect_progress = async {
        let first = updates.recv().await.unwrap();
        assert_eq!(first.translated_subject.as_deref(), Some("译 Project"));
        assert_eq!(first.body_edits.len(), 23);
        assert_eq!(first.body_edits[22].text, "译 Paragraph 22");
        release_second.send(()).unwrap();
        let second = updates.recv().await.unwrap();
        assert!(second.translated_subject.is_none());
        assert_eq!(second.body_edits.len(), 7);
        assert_eq!(second.body_edits[0].index, 23);
        assert_eq!(second.body_edits[6].text, "译 Paragraph 29");
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(generate, inspect_progress)
    })
    .await
    .unwrap();
    let result = result.unwrap();
    assert_eq!(result.provider_id, selected_id);
    assert_eq!(result.provider_name, "Second");
    assert_eq!(result.model, "second-large");
    assert_eq!(result.endpoint_host, selected_host);
    assert_eq!(result.action, EmailAiAction::Translate);
    let EmailAiOutput::Translation {
        translated_subject,
        body_edits,
    } = result.output
    else {
        panic!("expected translation");
    };
    let batches = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        batches
            .iter()
            .map(|(length, _)| *length)
            .collect::<Vec<_>>(),
        [24, 7]
    );
    for (_, request) in batches {
        assert_eq!(request.path, "/second/v1/chat/completions");
        assert_eq!(request.header("Host"), Some(selected_host.as_str()));
        assert_eq!(request.header("Authorization"), Some("Bearer second-key"));
        assert_eq!(request.body["model"], "second-large");
    }
    assert_eq!(translated_subject.as_deref(), Some("译 Project"));
    assert_eq!(body_edits.len(), 30);
    for (i, edit) in body_edits.iter().enumerate() {
        assert_eq!(edit.index, i);
        assert_eq!(edit.text, format!("译 Paragraph {i}"));
    }
}

#[tokio::test]
async fn draft_test_uses_fixed_sample_authentication_and_normalized_address_without_saving() {
    let (_temp, _, ai) = fixture();
    for authenticated in [false, true] {
        let response = serde_json::json!({ "choices": [
            { "message": { "content": "echo: synthetic-test-key" }, "finish_reason": "stop" },
            { "message": { "content": ["secondary choice"] } },
        ] })
        .to_string();
        let (endpoint, captured, server) =
            mock_service("200 OK", response, "", ready(()), true).await;
        let mut config = draft(
            None,
            &endpoint,
            if authenticated {
                key("synthetic-test-key")
            } else {
                CredentialUpdate::Remove
            },
        );
        config.models.push(member("draft-model", false));
        let result = ai.test_connection(config, "draft-model").await.unwrap();
        assert_eq!(result.model, "draft-model");
        assert_eq!(
            result.endpoint_host,
            normalize_endpoint(&endpoint).unwrap().authority()
        );
        assert!(!serde_json::to_string(&result)
            .unwrap()
            .contains("synthetic-test-key"));
        let request = captured.await.unwrap();
        assert_eq!(request.path, "/custom/v1/chat/completions");
        assert_eq!(request.body["model"], "draft-model");
        assert_eq!(request.body["stream"], false);
        assert_eq!(
            request.header("Authorization"),
            authenticated.then_some("Bearer synthetic-test-key")
        );
        let input: serde_json::Value =
            serde_json::from_str(request.body["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(input["subject"], "连接测试");
        assert!(input["body"].as_str().unwrap().contains("固定样例"));
        assert!(ai.settings().unwrap().providers.is_empty());
        server.await.unwrap();
    }
}

#[tokio::test]
async fn a_connection_test_rejects_a_missing_or_removed_member_before_sending() {
    let (_temp, _, ai) = fixture();
    let (endpoint, mut captured, server) =
        mock_service("200 OK", completion("ok"), "", ready(()), true).await;
    let saved = ai
        .save_provider(draft(None, &endpoint, key("saved-key")))
        .unwrap();
    let id = &saved.providers[0].id;
    for models in [vec![], vec![member("draft-only", true)]] {
        let mut edited = draft(Some(id.clone()), &endpoint, CredentialUpdate::Keep);
        edited.models = models;
        assert!(matches!(
            ai.test_connection(edited, SAMPLE_MODEL).await,
            Err(CoreError::InvalidInput(_))
        ));
        assert!(matches!(
            captured.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }
    let mut edited = draft(Some(id.clone()), &endpoint, CredentialUpdate::Keep);
    edited.models = vec![member("draft-only", false)];
    let result = ai.test_connection(edited, "draft-only").await.unwrap();
    assert_eq!(result.model, "draft-only");
    let request = captured.await.unwrap();
    assert_eq!(request.body["model"], "draft-only");
    assert_eq!(request.header("Authorization"), Some("Bearer saved-key"));
    assert_eq!(ai.settings().unwrap().providers, saved.providers);
    server.await.unwrap();
}

#[tokio::test]
async fn localhost_requests_connect_to_loopback() {
    let (_temp, _, ai) = fixture();
    let (endpoint, captured, server) =
        mock_service("200 OK", completion("ok"), "", ready(()), true).await;
    let endpoint = endpoint.replace("127.0.0.1", "localhost");
    ai.test_connection(
        draft(None, &endpoint, CredentialUpdate::Remove),
        SAMPLE_MODEL,
    )
    .await
    .unwrap();
    assert!(captured.await.unwrap().headers.contains("localhost"));
    server.await.unwrap();
}

#[tokio::test]
async fn response_errors_are_localized_and_never_include_raw_service_data() {
    let (_temp, _, ai) = fixture();
    for (status, body, extra, expected_code, hint) in [
        ("302 Found", "private-service-body".into(), "Location: http://127.0.0.1:1/never-follow\r\n", "network", "重定向"),
        ("401 Unauthorized", "private-service-body".into(), "", "authentication", "凭据"),
        ("403 Forbidden", "private-service-body".into(), "", "authentication", "凭据"),
        ("429 Too Many Requests", "private-service-body".into(), "", "network", "频繁"),
        ("404 Not Found", "private-service-body".into(), "", "invalid_input", "模型 ID"),
        ("500 Internal Server Error", "private-service-body".into(), "", "network", "暂时"),
        ("200 OK", "private-service-body".into(), "", "network", "文本"),
        ("200 OK", "{\"choices\":[]}".into(), "", "network", "文本"),
        ("200 OK", completion("  "), "", "network", "文本"),
        ("200 OK", "{\"choices\":[{\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"private-service-body\"}]},\"finish_reason\":\"stop\"}]}".into(), "", "network", "文本"),
        ("200 OK", "{\"choices\":[{\"message\":{\"content\":\"private-service-body\"},\"finish_reason\":\"length\"}]}".into(), "", "network", "截断"),
    ] {
        let (endpoint, _captured, server) = mock_service(status, body, extra, ready(()), true).await;
        let error: IpcError = ai.test_connection(draft(None, &endpoint, key("private-test-key")), SAMPLE_MODEL).await.unwrap_err().into();
        assert_eq!(error.code, expected_code);
        assert!(error.message.contains(hint), "{}", error.message);
        assert!(!error.message.contains("private-service-body") && !error.message.contains("private-test-key"));
        server.await.unwrap();
    }
}

#[tokio::test]
async fn response_size_and_total_timeout_are_enforced() {
    let (_temp, _, mut ai) = fixture();
    for with_length in [true, false] {
        let (endpoint, _captured, server) = mock_service(
            "200 OK",
            "x".repeat(client::MAX_RESPONSE_BYTES + 1),
            "",
            ready(()),
            with_length,
        )
        .await;
        let error = ai
            .test_connection(
                draft(None, &endpoint, CredentialUpdate::Remove),
                SAMPLE_MODEL,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("1 MiB"));
        server.await.unwrap();
    }
    ai.client = ChatClient::new(Duration::from_millis(40), client::MAX_RESPONSE_BYTES).unwrap();
    let (endpoint, _captured, server) = mock_service(
        "200 OK",
        completion("late"),
        "",
        std::future::pending(),
        true,
    )
    .await;
    let error = ai
        .test_connection(
            draft(None, &endpoint, CredentialUpdate::Remove),
            SAMPLE_MODEL,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("超时"));
    server.abort();
}

fn cached_mail(raw: &[u8]) -> (tempfile::TempDir, Arc<crate::sync::MailSync>, String) {
    use crate::{accounts::Accounts, blobs::BlobStore, config::DataPaths, database::Database};
    let directory = tempfile::tempdir().unwrap();
    let paths = DataPaths::initialize(directory.path()).unwrap();
    let database = Arc::new(Database::open(&paths.database).unwrap());
    let blobs = BlobStore::new(paths, database.clone());
    let account = uuid::Uuid::new_v4().to_string();
    let id = uuid::Uuid::new_v4().to_string();
    database.with_connection(|db| {
        db.execute("INSERT INTO accounts(id,display_name,email,username,provider,auth_type,imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls) VALUES (?1,'Test','test@example.com','test','generic','password','imap.example.com',993,'tls','smtp.example.com',465,'tls')", [&account])?;
        db.execute("INSERT INTO messages(id,account_id,subject,date) VALUES (?1,?2,'Database preview',0)", rusqlite::params![id, account])?;
        Ok(())
    }).unwrap();
    let stored = blobs.store_eml(&account, &id, "2026-11", raw).unwrap();
    blobs.link_eml(&id, &stored).unwrap();
    let accounts = Arc::new(
        Accounts::new(
            database.clone(),
            blobs.clone(),
            Arc::new(MemorySecretStore::default()),
        )
        .unwrap(),
    );
    (
        directory,
        crate::sync::MailSync::new(database, blobs, accounts, |_| {}),
        id,
    )
}

#[tokio::test]
async fn summarizes_a_long_forward_with_one_bounded_request_and_keeps_the_deadline() {
    let (_temp, _, ai) = fixture();
    let background = "此前的沟通记录。\r\n".repeat(2300);
    let raw = format!(
        "Subject: Fwd: Contract\r\nDate: Fri, 4 Dec 2026 22:00:00 +0800\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n\
         请按下面的要求回传签字版 PDF。\r\n\
         ---------- Forwarded message ---------\r\n\
         {background}请回传合同，提交截止时间为12月15日17：30北京时间前。\r\n\
         {background}-----Original Message-----\r\n\
         最初的材料清单。\r\n截止日期：2026-11-01"
    );
    let (_mail_temp, mail, id) = cached_mail(raw.as_bytes());
    let reply = r#"{"category":"important","title":"回传签字合同","details":"回传签字版 PDF","deadline_excerpt":"12月15日17：30北京时间前"}"#;
    let (endpoint, request, server) =
        mock_service("200 OK", completion(reply), "", ready(()), true).await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    let settings = ai.select_features(selection(false, true)).unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        ai.generate(
            &mail,
            &id,
            EmailAiAction::Summarize,
            &settings.summarization_version,
        ),
    )
    .await
    .unwrap()
    .unwrap();

    let request = request.await.unwrap();
    server.await.unwrap();
    let payload: serde_json::Value =
        serde_json::from_str(request.body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let subject = payload["subject"].as_str().unwrap();
    let body = payload["body"].as_str().unwrap();
    assert_eq!(subject, "Fwd: Contract");
    assert!(subject.len() + body.len() <= message::MAX_INPUT_BYTES);
    assert!(body.starts_with("请按下面的要求回传签字版 PDF。"));
    assert!(body.contains("提交截止时间为12月15日17：30北京时间前。"));
    assert!(body.contains("最初的材料清单。"));

    let EmailAiOutput::Summary(summary) = result.output else {
        panic!("expected a structured summary");
    };
    assert!(summary.source_excerpted);
    assert_eq!(summary.title, "回传签字合同");
    assert_eq!(summary.details.as_deref(), Some("回传签字版 PDF"));
    let deadline = chrono::DateTime::parse_from_rfc3339("2026-12-15T17:30:00+08:00")
        .unwrap()
        .timestamp();
    assert_eq!(summary.deadline_at, Some(deadline));
}

#[tokio::test]
async fn generating_and_refreshing_summary_each_send_one_model_request_and_save_locally() {
    use crate::todos::{self, ReminderMode, TodoFields};

    let (_temp, _, ai) = fixture();
    let raw = concat!(
        "Subject: Contract follow-up\r\n",
        "Date: Fri, 20 Nov 2026 16:16:00 +0800\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n\r\n",
        "截至11月20日16：00，累计已收到部分材料。\n",
        "请回传签字版 PDF，提交截止时间为11月25日17： 30北京时间前。",
    );
    let (_mail_temp, mail, id) = cached_mail(raw.as_bytes());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/custom/v1", listener.local_addr().unwrap());
    let (captured, mut requests) = mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        let mut responses = [
            r#"{"category":"important","title":"Return the signed contract","details":"Send the PDF"}"#,
            r#"{"category":"important","title":"Return the signed contract","details":"Send the PDF","deadline_excerpt":"11月20日16：00"}"#,
            r#"{"category":"important","title":"Return the contract as a PDF","details":null,"deadline_excerpt":null}"#,
            r#"{"category":"invalid","title":"Do not replace","details":null,"deadline_excerpt":null}"#,
        ]
        .into_iter();
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            captured.send(read_mock_request(&mut socket).await).unwrap();
            let body = completion(responses.next().expect("unexpected model request"));
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    let settings = ai.select_features(selection(false, true)).unwrap();
    let generate = || {
        ai.generate(
            &mail,
            &id,
            EmailAiAction::Summarize,
            &settings.summarization_version,
        )
    };

    let error: IpcError = tokio::time::timeout(Duration::from_secs(5), generate())
        .await
        .unwrap()
        .unwrap_err()
        .into();
    assert_eq!(error.message, "模型返回的摘要格式有误，请重试");
    assert!(todos::list(&mail.database).unwrap().is_empty());
    requests.try_recv().unwrap();
    assert!(matches!(
        requests.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));

    let deadline = chrono::DateTime::parse_from_rfc3339("2026-11-25T17:30:00+08:00")
        .unwrap()
        .timestamp();
    let mut saved_id = None;
    for (title, details) in [
        ("Return the signed contract", Some("Send the PDF")),
        ("Return the contract as a PDF", None),
    ] {
        let result = tokio::time::timeout(Duration::from_secs(5), generate())
            .await
            .unwrap()
            .unwrap();
        let request = requests.try_recv().unwrap();
        assert_eq!(request.path, "/custom/v1/chat/completions");
        let prompt = request.body["messages"][0]["content"].as_str().unwrap();
        for field in ["category", "title", "details", "deadline_excerpt"] {
            assert!(prompt.contains(field), "{field}");
        }
        let EmailAiOutput::Summary(summary) = result.output else {
            panic!("expected a structured summary");
        };
        assert_eq!(summary.title, title);
        assert_eq!(summary.details.as_deref(), details);
        assert_eq!(summary.deadline_date, None);
        assert_eq!(summary.deadline_at, Some(deadline));
        assert!(!summary.source_excerpted);
        assert_eq!(ai.get_digest(&mail, &id).unwrap().unwrap().summary, summary);
        let fields = TodoFields {
            title: summary.title,
            details: summary.details,
            deadline_date: summary.deadline_date,
            deadline_at: summary.deadline_at,
            reminder_mode: ReminderMode::Custom,
            custom_reminder_at: Some(deadline - 1800),
            rearm_reminder: false,
        };
        let saved = todos::save_for_message(&mail.database, &id, &fields, deadline - 3600).unwrap();
        let items = todos::list(&mail.database).unwrap();
        let [item] = items.as_slice() else {
            panic!("expected one todo for the source email");
        };
        assert_eq!(item.id, saved);
        assert_eq!(item.title, "Return the signed contract");
        assert_eq!(item.details.as_deref(), Some("Send the PDF"));
        assert_eq!(item.deadline_at, Some(deadline));
        assert_eq!(item.reminder_mode, "custom");
        assert_eq!(item.reminder_at, Some(deadline - 1800));
        if let Some(previous) = saved_id.replace(saved) {
            assert_eq!(item.id, previous);
        }
        assert!(matches!(
            requests.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }
    assert!(generate().await.is_err());
    assert_eq!(
        ai.get_digest(&mail, &id).unwrap().unwrap().summary.title,
        "Return the contract as a PDF"
    );
    server.abort();
}

#[tokio::test]
async fn email_actions_send_only_original_mail_to_the_selected_model() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id) = cached_mail(b"Subject: Original subject\r\nFrom: excluded@example.test\r\nTo: excluded-recipient@example.test\r\nContent-Type: text/plain\r\n\r\nSelected body");
    let (translate_endpoint, mut translate_request, translate_server) = mock_service(
        "200 OK",
        completion("```json\n[\"Translated subject\",\"<script>literal text</script>\"]\n```"),
        "",
        ready(()),
        true,
    )
    .await;
    let summary_text = "**Action**: reply Friday. <em>Literal model output</em>";
    let summary_response = serde_json::json!({
        "title": "Reply Friday",
        "details": summary_text,
        "category": "important",
        "deadline_excerpt": null,
    });
    let (summary_endpoint, mut summary_request, summary_server) = mock_service(
        "200 OK",
        completion(&summary_response.to_string()),
        "",
        ready(()),
        true,
    )
    .await;
    let mut translate = draft(None, &translate_endpoint, CredentialUpdate::Remove);
    translate.name = "First service".into();
    translate.models = vec![member("inactive", false), member("first-model", true)];
    let translate_id = ai.save_provider(translate).unwrap().providers[0].id.clone();
    let mut summary = draft(None, &summary_endpoint, key("summary-test-key"));
    summary.name = "Second service".into();
    summary.models = vec![member("inactive", false), member("second-model", false)];
    let summary_id = ai.save_provider(summary).unwrap().providers[1].id.clone();
    let inactive = ai.settings().unwrap();
    for (action, version) in [
        (EmailAiAction::Translate, &inactive.translation_version),
        (EmailAiAction::Summarize, &inactive.summarization_version),
    ] {
        assert!(matches!(
            ai.generate(&mail, &id, action, version).await,
            Err(CoreError::InvalidInput(_))
        ));
    }
    let mut choices = selection(true, true);
    choices.target_language = TargetLanguage::English;
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let config = ai.select_features(choices).unwrap();
    mail.read_message(&id, false, "pipit-cid://").await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut translate_request)
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut summary_request)
            .await
            .is_err()
    );
    let translated = ai
        .generate(
            &mail,
            &id,
            EmailAiAction::Translate,
            &config.translation_version,
        )
        .await
        .unwrap();
    assert_eq!(translated.provider_id, translate_id);
    assert_eq!(translated.provider_name, "First service");
    assert_eq!(translated.model, "first-model");
    assert_eq!(
        translated.endpoint_host,
        normalize_endpoint(&translate_endpoint).unwrap().authority()
    );
    assert_eq!(translated.message_id, id);
    assert_eq!(translated.action, EmailAiAction::Translate);
    assert_eq!(translated.configuration_version, config.translation_version);
    let EmailAiOutput::Translation {
        translated_subject,
        body_edits,
    } = translated.output
    else {
        panic!("expected a translation");
    };
    assert_eq!(translated_subject.as_deref(), Some("Translated subject"));
    assert_eq!(body_edits.len(), 1);
    assert_eq!(body_edits[0].source, "Selected body");
    assert_eq!(body_edits[0].text, "<script>literal text</script>");
    let switched = ai
        .select_model(Some((&summary_id, "second-model")))
        .unwrap();
    assert_both_versions_changed(&config, &switched);
    assert!(switched.translation_enabled && switched.summarization_enabled);
    let summarized = ai
        .generate(
            &mail,
            &id,
            EmailAiAction::Summarize,
            &switched.summarization_version,
        )
        .await
        .unwrap();
    assert_eq!(summarized.provider_id, summary_id);
    assert_eq!(summarized.provider_name, "Second service");
    assert_eq!(summarized.model, "second-model");
    assert_eq!(
        summarized.endpoint_host,
        normalize_endpoint(&summary_endpoint).unwrap().authority()
    );
    assert_eq!(summarized.message_id, id);
    assert_eq!(summarized.action, EmailAiAction::Summarize);
    assert_eq!(
        summarized.configuration_version,
        switched.summarization_version
    );
    let public = serde_json::to_value(&summarized).unwrap();
    assert_eq!(public["provider_id"], summary_id);
    assert_eq!(public["provider_name"], "Second service");
    assert_eq!(public["action"], "summarize");
    assert_eq!(public["title"], "Reply Friday");
    assert_eq!(public["details"], summary_text);
    assert!(public["deadline_at"].is_null());
    assert!(public["deadline_date"].is_null());
    assert!(!public.to_string().contains("summary-test-key"));
    assert!(
        matches!(summarized.output, EmailAiOutput::Summary(summary) if summary.details.as_deref() == Some(summary_text))
    );
    for (request, expected_model, authorization, expected_input) in [
        (
            translate_request.await.unwrap(),
            "first-model",
            None,
            serde_json::json!(["Original subject", "Selected body"]),
        ),
        (
            summary_request.await.unwrap(),
            "second-model",
            Some("Bearer summary-test-key"),
            serde_json::json!({ "subject": "Original subject", "body": "Selected body" }),
        ),
    ] {
        assert_eq!(request.body["model"], expected_model);
        assert_eq!(request.header("Authorization"), authorization);
        assert_eq!(request.path, "/custom/v1/chat/completions");
        assert!(request.body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("英语"));
        let data: serde_json::Value =
            serde_json::from_str(request.body["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(data, expected_input);
        let body = request.body.to_string();
        for excluded in [
            "excluded@example.test",
            "excluded-recipient@example.test",
            "summary-test-key",
        ] {
            assert!(!body.contains(excluded));
        }
    }
    translate_server.await.unwrap();
    summary_server.await.unwrap();
}

#[tokio::test]
async fn a_failed_mail_action_contacts_only_the_selected_provider() {
    let (_mail_temp, mail, id) = cached_mail(b"Subject: Private subject\r\n\r\nPrivate body");
    for action in [EmailAiAction::Translate, EmailAiAction::Summarize] {
        let (_temp, _, ai) = fixture();
        let (first_url, mut first, first_server) = mock_service(
            "200 OK",
            completion(r#"["Unexpected subject", "Unexpected body"]"#),
            "",
            ready(()),
            true,
        )
        .await;
        let (second_url, mut second, second_server) = mock_service(
            "429 Too Many Requests",
            "private-second-response".into(),
            "",
            ready(()),
            true,
        )
        .await;
        ai.save_provider(draft(None, &first_url, CredentialUpdate::Remove))
            .unwrap();
        let saved = ai
            .save_provider(draft(None, &second_url, key("selected-key")))
            .unwrap();
        assert_eq!(
            selected_model(&saved),
            Some((saved.providers[1].id.as_str(), SAMPLE_MODEL))
        );
        ai.select_translation_service(TranslationService::AiModel)
            .unwrap();
        let active = ai.select_features(selection(true, true)).unwrap();
        let version = action_version(&active, action);
        let error: IpcError = ai
            .generate(&mail, &id, action, version)
            .await
            .unwrap_err()
            .into();
        assert_eq!(error.code, "network");
        assert!(error.message.contains("频繁") && !error.message.contains("private"));
        assert!(matches!(
            first.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        let request = second.try_recv().unwrap();
        assert_eq!(request.body["model"], SAMPLE_MODEL);
        assert_eq!(request.header("Authorization"), Some("Bearer selected-key"));
        first_server.abort();
        second_server.await.unwrap();
    }
}

#[tokio::test]
async fn switching_providers_rejects_in_flight_results_and_allows_a_fresh_request() {
    let (_mail_temp, mail, id) = cached_mail(b"Subject: Subject\r\n\r\nBody");
    for action in [EmailAiAction::Translate, EmailAiAction::Summarize] {
        let (_temp, _, ai) = fixture();
        let ai = Arc::new(ai);
        let response = match action {
            EmailAiAction::Translate => completion(r#"["Translated subject", "Translated body"]"#),
            EmailAiAction::Summarize => completion(
                r#"{"category":"important","title":"Summary","details":null,"deadline_excerpt":null}"#,
            ),
        };
        let (release, gate) = oneshot::channel();
        let (old_url, captured, old_server) = mock_service(
            "200 OK",
            response.clone(),
            "",
            async move { gate.await.unwrap() },
            true,
        )
        .await;
        let (new_url, fresh_request, new_server) =
            mock_service("200 OK", response, "", ready(()), true).await;
        ai.save_provider(draft(None, &old_url, key("old-key")))
            .unwrap();
        let mut new_provider = draft(None, &new_url, key("new-key"));
        new_provider.models[0].enabled = false;
        let new_id = ai.save_provider(new_provider).unwrap().providers[1]
            .id
            .clone();
        ai.select_translation_service(TranslationService::AiModel)
            .unwrap();
        let active = ai.select_features(selection(true, true)).unwrap();
        let old_version = action_version(&active, action);
        let running = {
            let ai = ai.clone();
            let mail = mail.clone();
            let id = id.clone();
            let version = old_version.to_owned();
            tokio::spawn(async move {
                ai.generate_with_progress(&mail, &id, action, &version, |_| {
                    panic!("stale result reached the translation channel")
                })
                .await
            })
        };
        let request = tokio::time::timeout(Duration::from_secs(5), captured)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.header("Authorization"), Some("Bearer old-key"));
        let mut duplicate = std::pin::pin!(ai.generate(&mail, &id, action, old_version));
        match action {
            EmailAiAction::Translate => {
                assert!((&mut duplicate)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("正在进行"));
            }
            EmailAiAction::Summarize => assert!(futures_util::poll!(&mut duplicate).is_pending()),
        }

        // Keep the model string identical across providers so the ticket must track its destination.
        let switched = match action {
            EmailAiAction::Translate => ai.select_model(Some((&new_id, SAMPLE_MODEL))).unwrap(),
            EmailAiAction::Summarize => ai
                .save_provider(draft(
                    Some(new_id.clone()),
                    &new_url,
                    CredentialUpdate::Keep,
                ))
                .unwrap(),
        };
        assert!(switched.translation_enabled && switched.summarization_enabled);
        assert_both_versions_changed(&active, &switched);
        let version = action_version(&switched, action);
        let fresh = tokio::time::timeout(
            Duration::from_secs(5),
            ai.generate(&mail, &id, action, version),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(fresh.action, action);
        assert_eq!(fresh.provider_id, new_id);
        assert_eq!(fresh.model, SAMPLE_MODEL);
        assert_eq!(fresh.configuration_version, version);
        assert_eq!(
            fresh.endpoint_host,
            normalize_endpoint(&new_url).unwrap().authority()
        );
        assert_eq!(
            fresh_request.await.unwrap().header("Authorization"),
            Some("Bearer new-key")
        );

        release.send(()).unwrap();
        if action == EmailAiAction::Summarize {
            assert!(duplicate
                .await
                .unwrap_err()
                .to_string()
                .contains("设置已改变"));
        }
        assert!(running
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("设置已改变"));
        assert!(ai.requests.lock().unwrap().is_empty());
        assert!(ai.generate(&mail, &id, action, old_version).await.is_err());
        old_server.await.unwrap();
        new_server.await.unwrap();
    }
}
