use crate::AppState;
use pipit_core::i18n;
use pipit_core::{
    compose::{
        drafts_view::{DraftListPage, DraftListRequest, DraftMailbox, DraftPreview},
        DraftEditor,
    },
    error::IpcError,
};
use tauri::State;

#[tauri::command]
pub async fn get_draft_preview(
    state: State<'_, AppState>,
    id: String,
    account_id: String,
    folder_id: Option<String>,
    remote: bool,
    load_images: bool,
) -> Result<DraftPreview, IpcError> {
    let load_images = load_images
        || state
            .preferences
            .lock()
            .map_err(|_| {
                pipit_core::CoreError::Internal(
                    i18n::pick("设置锁不可用", "Settings are temporarily unavailable").into(),
                )
            })?
            .load_remote_images;
    let origin = if cfg!(target_os = "windows") {
        "http://pipit-cid.localhost"
    } else {
        "pipit-cid://localhost"
    };
    Ok(state
        .mail
        .get_draft_preview(
            &id,
            &account_id,
            folder_id.as_deref(),
            remote,
            load_images,
            origin,
        )
        .await?)
}

#[tauri::command]
pub async fn list_draft_items(
    state: State<'_, AppState>,
    request: DraftListRequest,
) -> Result<DraftListPage, IpcError> {
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || mail.list_draft_items(&request))
            .await
            .map_err(|_| {
                pipit_core::CoreError::Internal(
                    i18n::pick(
                        "无法读取草稿列表，请重试",
                        "Could not load drafts. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn open_draft_item(
    state: State<'_, AppState>,
    id: String,
    account_id: String,
    folder_id: Option<String>,
    remote: bool,
) -> Result<DraftEditor, IpcError> {
    let draft = state
        .mail
        .open_draft_item(&id, &account_id, folder_id.as_deref(), remote)
        .await?;
    Ok(state.mail.draft_editor(draft)?)
}

#[tauri::command]
pub async fn delete_draft_item(
    state: State<'_, AppState>,
    id: String,
    account_id: String,
    folder_id: Option<String>,
    remote: bool,
) -> Result<(), IpcError> {
    let mail = state.mail.clone();
    let delete_account = account_id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        mail.delete_draft_item(&id, &delete_account, folder_id.as_deref(), remote)
    })
    .await
    .map_err(|_| {
        pipit_core::CoreError::Internal(
            i18n::pick(
                "无法删除草稿，请重试",
                "Could not delete the draft. Try again.",
            )
            .into(),
        )
    })??;
    state.mail.wake(Some(&account_id)).await;
    Ok(())
}

#[tauri::command]
pub async fn resolve_draft_conflict(
    state: State<'_, AppState>,
    id: String,
    account_id: String,
    use_server: bool,
) -> Result<(), IpcError> {
    state
        .mail
        .resolve_draft_conflict(&id, &account_id, use_server)
        .await?;
    state.mail.wake(Some(&account_id)).await;
    Ok(())
}

#[tauri::command]
pub async fn get_draft_mailboxes(
    state: State<'_, AppState>,
) -> Result<Vec<DraftMailbox>, IpcError> {
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || mail.get_draft_mailboxes())
            .await
            .map_err(|_| {
                pipit_core::CoreError::Internal(
                    i18n::pick(
                        "无法读取草稿箱列表，请重试",
                        "Could not load draft mailboxes. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}
