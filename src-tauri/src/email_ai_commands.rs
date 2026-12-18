use crate::AppState;
use pipit_core::i18n;
use pipit_core::{
    email_ai::{
        AutoDigestScope, AutoDigestSelection, ConnectionTest, CredentialUpdate, EmailAi,
        EmailAiAction, EmailAiResult, EmailAiSettings, EmailSummary, FeatureSelection,
        PrivacyRulesSelection, PrivacySelection, ProviderDraft, SchedulingSelection, ScopePreview,
        StoredDigest, SummaryFilter, SummaryItem, SummaryOverviewSection, SummaryProgress,
        SummaryRunResult, TranslationProviderDraft, TranslationService, TranslationUpdate,
    },
    error::IpcError,
    events::{CoreEvent, EVENT_NAME},
    CoreError,
};
use serde::Deserialize;
use tauri::{
    ipc::{Channel, JavaScriptChannelId},
    AppHandle, Emitter, State, Webview,
};

#[derive(Deserialize)]
pub struct ModelSelection {
    id: String,
    model: String,
}

#[tauri::command]
pub fn get_email_ai_settings(state: State<'_, AppState>) -> Result<EmailAiSettings, IpcError> {
    Ok(state.email_ai()?.settings()?)
}

async fn update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    operation: impl FnOnce(&EmailAi) -> pipit_core::Result<EmailAiSettings> + Send + 'static,
) -> Result<EmailAiSettings, IpcError> {
    let email_ai = state.email_ai()?;
    let settings = tauri::async_runtime::spawn_blocking(move || operation(&email_ai))
        .await
        .map_err(|_| {
            IpcError::from(CoreError::Internal(
                i18n::pick(
                    "无法完成 AI 设置操作，请重试",
                    "Could not update AI settings. Try again.",
                )
                .into(),
            ))
        })??;
    let _ = app.emit(EVENT_NAME, CoreEvent::EmailAiSettingsChanged);
    Ok(settings)
}

#[tauri::command]
pub async fn save_email_ai_provider(
    app: AppHandle,
    state: State<'_, AppState>,
    draft: ProviderDraft,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, move |ai| ai.save_provider(draft)).await
}
#[tauri::command]
pub async fn delete_email_ai_provider(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, move |ai| ai.delete_provider(&id)).await
}
#[tauri::command]
pub async fn select_email_ai_model(
    app: AppHandle,
    state: State<'_, AppState>,
    selection: Option<ModelSelection>,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, move |ai| {
        ai.select_model(
            selection
                .as_ref()
                .map(|target| (target.id.as_str(), target.model.as_str())),
        )
    })
    .await
}
#[tauri::command]
pub async fn select_email_ai_features(
    app: AppHandle,
    state: State<'_, AppState>,
    selection: FeatureSelection,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, move |ai| ai.select_features(selection)).await
}

#[tauri::command]
pub async fn select_email_ai_privacy(
    app: AppHandle,
    state: State<'_, AppState>,
    selection: PrivacySelection,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, move |ai| ai.select_privacy(selection)).await
}

#[tauri::command]
pub async fn save_email_ai_privacy_rules(
    app: AppHandle,
    state: State<'_, AppState>,
    selection: PrivacyRulesSelection,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, move |ai| ai.save_privacy_rules(selection)).await
}

#[tauri::command]
pub async fn restore_email_ai_digests(state: State<'_, AppState>) -> Result<usize, IpcError> {
    let email_ai = state.email_ai()?;
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || email_ai.restore_digests(&mail))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法恢复邮件摘要，请重试",
                        "Could not restore email digests. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn select_email_ai_scheduling(
    app: AppHandle,
    state: State<'_, AppState>,
    selection: SchedulingSelection,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, move |ai| ai.select_scheduling(selection)).await
}

#[tauri::command]
pub async fn select_auto_digest_scope(
    app: AppHandle,
    state: State<'_, AppState>,
    selection: AutoDigestSelection,
) -> Result<EmailAiSettings, IpcError> {
    let mail = state.mail.clone();
    update_settings(app, state, move |ai| {
        ai.select_auto_digest(&mail, selection)
    })
    .await
}

#[tauri::command]
pub async fn resume_auto_digests(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, EmailAi::resume_auto_digests).await
}

#[tauri::command]
pub async fn preview_auto_digest_scope(
    state: State<'_, AppState>,
    scope: AutoDigestScope,
) -> Result<ScopePreview, IpcError> {
    let email_ai = state.email_ai()?;
    let mail = state.mail.clone();
    Ok(tauri::async_runtime::spawn_blocking(move || {
        email_ai.preview_auto_digest_scope(&mail, &scope)
    })
    .await
    .map_err(|_| {
        CoreError::Internal(
            i18n::pick(
                "无法预览自动摘要范围，请重试",
                "Could not preview auto-digest scope. Try again.",
            )
            .into(),
        )
    })??)
}

#[tauri::command]
pub async fn get_email_ai_digest(
    state: State<'_, AppState>,
    message_id: String,
) -> Result<Option<StoredDigest>, IpcError> {
    let email_ai = state.email_ai()?;
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || email_ai.get_digest(&mail, &message_id))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法读取邮件摘要，请重试",
                        "Could not load email digest. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn count_email_ai_digests(state: State<'_, AppState>) -> Result<u64, IpcError> {
    let email_ai = state.email_ai()?;
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || email_ai.digest_count(&mail))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法统计摘要数量，请重试",
                        "Could not count digests. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn clear_email_ai_digests(state: State<'_, AppState>) -> Result<usize, IpcError> {
    let email_ai = state.email_ai()?;
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || email_ai.clear_digests(&mail))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法清空摘要，请重试",
                        "Could not clear digests. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn query_email_summary(
    state: State<'_, AppState>,
    filter: SummaryFilter,
) -> Result<Vec<SummaryItem>, IpcError> {
    let email_ai = state.email_ai()?;
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || email_ai.query_summary(&mail, &filter))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法查询邮件摘要，请重试",
                        "Could not query email summaries. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn get_email_summary_source(
    state: State<'_, AppState>,
    message_id: String,
) -> Result<String, IpcError> {
    let email_ai = state.email_ai()?;
    let mail = state.mail.clone();
    Ok(tauri::async_runtime::spawn_blocking(move || {
        email_ai.summary_source_folder(&mail, &message_id)
    })
    .await
    .map_err(|_| {
        CoreError::Internal(
            i18n::pick(
                "无法定位摘要来源，请重试",
                "Could not locate summary source. Try again.",
            )
            .into(),
        )
    })??)
}

#[tauri::command]
pub async fn run_email_summary(
    state: State<'_, AppState>,
    filter: SummaryFilter,
    run_id: String,
    configuration_version: String,
    regenerate: bool,
    on_progress: Channel<SummaryProgress>,
) -> Result<SummaryRunResult, IpcError> {
    Ok(state
        .email_ai()?
        .run_summary(
            &state.mail,
            &filter,
            &run_id,
            &configuration_version,
            regenerate,
            |update| {
                on_progress.send(update).map_err(|_| {
                    CoreError::Internal(
                        i18n::pick(
                            "无法显示摘要进度，请重试",
                            "Could not display summary progress. Try again.",
                        )
                        .into(),
                    )
                })
            },
        )
        .await?)
}

#[tauri::command]
pub fn cancel_email_summary(state: State<'_, AppState>, run_id: String) -> Result<(), IpcError> {
    state.email_ai()?.cancel_summary(&run_id);
    Ok(())
}

#[tauri::command]
pub async fn regenerate_email_summary_item(
    state: State<'_, AppState>,
    message_id: String,
    configuration_version: String,
) -> Result<EmailSummary, IpcError> {
    Ok(state
        .email_ai()?
        .regenerate_summary_item(&state.mail, &message_id, &configuration_version)
        .await?)
}

#[tauri::command]
pub async fn generate_email_summary_overview(
    state: State<'_, AppState>,
    filter: SummaryFilter,
    run_id: String,
    configuration_version: String,
    on_started: Channel<()>,
) -> Result<Option<Vec<SummaryOverviewSection>>, IpcError> {
    Ok(state
        .email_ai()?
        .generate_summary_overview(
            &state.mail,
            &filter,
            &run_id,
            &configuration_version,
            || {
                on_started.send(()).map_err(|_| {
                    CoreError::Internal(
                        i18n::pick(
                            "无法显示邮报生成进度，请重试",
                            "Could not display mail digest progress. Try again.",
                        )
                        .into(),
                    )
                })
            },
        )
        .await?)
}

#[tauri::command]
pub async fn select_email_translation_service(
    app: AppHandle,
    state: State<'_, AppState>,
    service: TranslationService,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, move |ai| ai.select_translation_service(service)).await
}

#[tauri::command]
pub async fn save_email_translation_provider(
    app: AppHandle,
    state: State<'_, AppState>,
    draft: TranslationProviderDraft,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, move |ai| ai.save_translation_provider(draft)).await
}

#[tauri::command]
pub async fn test_email_translation_connection(
    state: State<'_, AppState>,
    draft: TranslationProviderDraft,
) -> Result<ConnectionTest, IpcError> {
    Ok(state.email_ai()?.test_translation_connection(draft).await?)
}

#[tauri::command]
pub async fn retry_email_ai_cleanup(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<EmailAiSettings, IpcError> {
    update_settings(app, state, |ai| ai.retry_cleanup()).await
}

#[tauri::command]
pub async fn list_email_ai_models(
    state: State<'_, AppState>,
    id: Option<String>,
    endpoint: String,
    credential: CredentialUpdate,
) -> Result<Vec<String>, IpcError> {
    let email_ai = state.email_ai()?;
    Ok(email_ai
        .list_models(id.as_deref(), &endpoint, &credential)
        .await?)
}

#[tauri::command]
pub async fn test_email_ai_connection(
    state: State<'_, AppState>,
    draft: ProviderDraft,
    model: String,
) -> Result<ConnectionTest, IpcError> {
    let email_ai = state.email_ai()?;
    Ok(email_ai.test_connection(draft, &model).await?)
}
#[tauri::command]
pub async fn run_email_ai(
    state: State<'_, AppState>,
    webview: Webview,
    message_id: String,
    action: EmailAiAction,
    configuration_version: String,
    on_batch: Option<JavaScriptChannelId>,
) -> Result<EmailAiResult, IpcError> {
    let on_batch = on_batch.map(|id| id.channel_on::<_, TranslationUpdate>(webview));
    let email_ai = state.email_ai()?;
    if let Some(channel) = on_batch {
        return Ok(email_ai
            .generate_with_progress(
                &state.mail,
                &message_id,
                action,
                &configuration_version,
                |update| {
                    channel.send(update).map_err(|_| {
                        CoreError::Network(
                            i18n::pick(
                                "无法显示分段译文，请重试",
                                "Could not display the partial translation. Try again.",
                            )
                            .into(),
                        )
                    })
                },
            )
            .await?);
    }
    Ok(email_ai
        .generate(&state.mail, &message_id, action, &configuration_version)
        .await?)
}
