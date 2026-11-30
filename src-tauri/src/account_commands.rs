use crate::AppState;
use pipit_core::{
    accounts::{Account, AccountSettings},
    error::IpcError,
    events::{CoreEvent, EVENT_NAME},
    provider::{ProviderDialect, ProviderPreset},
    secrets::Secret,
    CoreError,
};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
pub fn provider_presets() -> Vec<ProviderPreset> {
    ProviderDialect::ALL
        .into_iter()
        .map(ProviderDialect::preset)
        .collect()
}

#[tauri::command]
pub fn list_accounts(state: State<'_, AppState>) -> Result<Vec<Account>, IpcError> {
    Ok(state.accounts.list()?)
}

#[tauri::command]
pub async fn test_account(
    state: State<'_, AppState>,
    id: Option<String>,
    settings: AccountSettings,
    password: Option<String>,
) -> Result<(), IpcError> {
    Ok(state
        .accounts
        .test(id.as_deref(), settings, password.map(Secret::new))
        .await?)
}

#[tauri::command]
pub async fn save_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: Option<String>,
    settings: AccountSettings,
    password: Option<String>,
) -> Result<Account, IpcError> {
    let account = state
        .accounts
        .save(id.as_deref(), settings, password.map(Secret::new))
        .await?;
    state.mail.restart(&account.id).await?;
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(account)
}

#[tauri::command]
pub async fn authorize_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: Option<String>,
    settings: AccountSettings,
    client_secret: Option<String>,
) -> Result<Account, IpcError> {
    let client_id = {
        let preferences = state
            .preferences
            .lock()
            .map_err(|_| CoreError::Internal("设置锁不可用".into()))?;
        match settings.provider {
            ProviderDialect::Gmail => preferences.gmail_oauth_client_id().to_owned(),
            ProviderDialect::Outlook => preferences.outlook_oauth_client_id().to_owned(),
            _ => return Err(CoreError::InvalidInput("此服务商不支持 OAuth 登录".into()).into()),
        }
    };
    let account = state
        .accounts
        .authorize(
            id.as_deref(),
            settings,
            &client_id,
            client_secret.map(Secret::new),
            |url| {
                app.opener()
                    .open_url(url, None::<&str>)
                    .map_err(|_| CoreError::Internal("无法打开系统浏览器".into()))
            },
        )
        .await?;
    state.mail.restart(&account.id).await?;
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(account)
}

#[tauri::command]
pub async fn delete_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), IpcError> {
    state.mail.delete_account(&id).await?;
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(())
}

#[tauri::command]
pub fn get_account_avatar(
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<pipit_core::avatars::AccountAvatar>, IpcError> {
    let avatars =
        pipit_core::avatars::AvatarStore::new(state.paths.clone(), state.database.clone());
    Ok(avatars.get(&id)?)
}

#[tauri::command]
pub async fn upload_account_avatar(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    path: String,
) -> Result<Option<pipit_core::avatars::AccountAvatar>, IpcError> {
    let avatars =
        pipit_core::avatars::AvatarStore::new(state.paths.clone(), state.database.clone());
    let avatar = avatars.upload(&id, std::path::Path::new(&path))?;
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(avatar)
}

#[tauri::command]
pub async fn refresh_account_avatar(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<pipit_core::avatars::AccountAvatar>, IpcError> {
    let account = state.accounts.get(&id)?;
    let token = state
        .accounts
        .avatar_access_token(&account)
        .await
        .unwrap_or(None);
    let avatars =
        pipit_core::avatars::AvatarStore::new(state.paths.clone(), state.database.clone());
    let avatar = avatars.refresh(&account, token).await?;
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(avatar)
}

#[tauri::command]
pub async fn reset_account_avatar(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<pipit_core::avatars::AccountAvatar>, IpcError> {
    let account = state.accounts.get(&id)?;
    let avatars =
        pipit_core::avatars::AvatarStore::new(state.paths.clone(), state.database.clone());
    avatars.reset(&id)?;
    let token = state
        .accounts
        .avatar_access_token(&account)
        .await
        .unwrap_or(None);
    let avatar = avatars.refresh(&account, token).await?;
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(avatar)
}
