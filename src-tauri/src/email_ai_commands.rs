use crate::AppState;
use pipit_core::{
    email_ai::{
        ConnectionTest, CredentialUpdate, EmailAi, EmailAiAction, EmailAiResult, EmailAiSettings,
        FeatureSelection, ProviderDraft, TranslationProviderDraft, TranslationService,
        TranslationUpdate,
    },
    error::IpcError,
    events::{CoreEvent, EVENT_NAME},
    CoreError,
};
use serde::Deserialize;
use tauri::{ipc::JavaScriptChannelId, AppHandle, Emitter, State, Webview};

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
            IpcError::from(CoreError::Internal("无法完成 AI 设置操作，请重试".into()))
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
                    channel
                        .send(update)
                        .map_err(|_| CoreError::Network("无法显示分段译文，请重试".into()))
                },
            )
            .await?);
    }
    Ok(email_ai
        .generate(&state.mail, &message_id, action, &configuration_version)
        .await?)
}
