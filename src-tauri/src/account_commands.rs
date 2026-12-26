use crate::AppState;
use pipit_core::i18n;
use pipit_core::{
    accounts::{Account, AccountDraft, AccountSettings, AuthState},
    aliases::{self, AccountAlias},
    discovery::{discover_domain, DomainDiscovery},
    error::IpcError,
    events::{CoreEvent, EVENT_NAME},
    provider::ProviderDialect,
    secrets::Secret,
    setup::{match_email_setup, SetupMatch, SetupProfileId},
    CoreError,
};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
pub fn match_account_setup(email: String) -> Result<SetupMatch, IpcError> {
    Ok(match_email_setup(&email)?)
}

#[tauri::command]
pub async fn discover_account_servers(domain: String) -> Result<DomainDiscovery, IpcError> {
    Ok(discover_domain(&domain).await?)
}

#[tauri::command]
pub fn list_accounts(state: State<'_, AppState>) -> Result<Vec<Account>, IpcError> {
    Ok(state.accounts.list()?)
}

#[tauri::command]
pub fn list_account_aliases(state: State<'_, AppState>) -> Result<Vec<AccountAlias>, IpcError> {
    Ok(aliases::list(&state.database)?)
}

#[tauri::command]
pub fn save_account_alias(
    app: AppHandle,
    state: State<'_, AppState>,
    alias: AccountAlias,
) -> Result<AccountAlias, IpcError> {
    let saved = aliases::save(&state.database, alias)?;
    state.mail.wake_contacts();
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(saved)
}

#[tauri::command]
pub fn delete_account_alias(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    id: String,
) -> Result<(), IpcError> {
    aliases::delete(&state.database, &account_id, &id)?;
    state.mail.wake_contacts();
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(())
}

#[tauri::command]
pub async fn test_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: Option<String>,
    settings: AccountSettings,
    profile: Option<SetupProfileId>,
    password: Option<String>,
) -> Result<(), IpcError> {
    let previous = id.as_deref().map(|id| state.accounts.get(id)).transpose()?;
    let result = state
        .accounts
        .test(
            id.as_deref(),
            AccountDraft { settings, profile },
            password.map(Secret::new),
        )
        .await;
    if let Some(previous) = previous {
        if let Ok(account) = state.accounts.get(&previous.id) {
            if account.auth_state != previous.auth_state {
                let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
                if account.auth_state == AuthState::Ready {
                    state.mail.wake(Some(&account.id)).await;
                }
            }
        }
    }
    Ok(result?)
}

#[tauri::command]
pub async fn save_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: Option<String>,
    settings: AccountSettings,
    profile: Option<SetupProfileId>,
    password: Option<String>,
) -> Result<Account, IpcError> {
    let account = state
        .accounts
        .save(
            id.as_deref(),
            AccountDraft { settings, profile },
            password.map(Secret::new),
        )
        .await?;
    state.mail.restart(&account.id).await?;
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(account)
}

#[tauri::command]
pub fn begin_account_authorization(state: State<'_, AppState>) -> Result<uuid::Uuid, IpcError> {
    Ok(state.accounts.begin_authorization()?)
}

#[tauri::command]
pub fn cancel_account_authorization(
    state: State<'_, AppState>,
    attempt_id: uuid::Uuid,
) -> Result<bool, IpcError> {
    Ok(state.accounts.cancel_authorization(attempt_id)?)
}

#[tauri::command]
pub async fn authorize_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: Option<String>,
    settings: AccountSettings,
    profile: Option<SetupProfileId>,
    client_secret: Option<String>,
    attempt_id: uuid::Uuid,
) -> Result<Account, IpcError> {
    let client_id = {
        let preferences = state.preferences.lock().map_err(|_| {
            CoreError::Internal(
                i18n::pick("设置锁不可用", "Settings are temporarily unavailable").into(),
            )
        })?;
        match settings.provider {
            ProviderDialect::Gmail => preferences.gmail_oauth_client_id().to_owned(),
            ProviderDialect::Outlook => preferences.outlook_oauth_client_id().to_owned(),
            _ => {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "此服务商不支持 OAuth 登录",
                        "This provider does not support OAuth sign-in",
                    )
                    .into(),
                )
                .into())
            }
        }
    };
    let account = state
        .accounts
        .authorize(
            id.as_deref(),
            AccountDraft { settings, profile },
            &client_id,
            client_secret.map(Secret::new),
            attempt_id,
            |url| {
                app.opener().open_url(url, None::<&str>).map_err(|_| {
                    CoreError::Internal(
                        i18n::pick("无法打开系统浏览器", "Could not open the system browser")
                            .into(),
                    )
                })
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
    let paths = state.paths.clone();
    let database = state.database.clone();
    let avatar = tauri::async_runtime::spawn_blocking(move || {
        let avatars = pipit_core::avatars::AvatarStore::new(paths, database);
        avatars.upload(&id, std::path::Path::new(&path))
    })
    .await
    .map_err(|_| {
        CoreError::Internal(
            i18n::pick(
                "无法上传账号头像，请重试",
                "Could not upload account avatar. Try again.",
            )
            .into(),
        )
    })??;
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
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    let token = state
        .accounts
        .avatar_access_token(&account)
        .await
        .unwrap_or(None);
    let avatar = avatars.refresh(&account, token).await?;
    let _ = app.emit(EVENT_NAME, CoreEvent::AccountsChanged);
    Ok(avatar)
}
