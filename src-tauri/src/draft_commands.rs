use crate::AppState;
use pipit_core::{
    compose::{
        drafts_view::{DraftListPage, DraftListRequest, DraftMailbox},
        Draft,
    },
    error::IpcError,
};
use tauri::State;

#[tauri::command]
pub fn list_draft_items(
    state: State<'_, AppState>,
    request: DraftListRequest,
) -> Result<DraftListPage, IpcError> {
    Ok(state.mail.list_draft_items(&request)?)
}

#[tauri::command]
pub async fn open_draft_item(
    state: State<'_, AppState>,
    id: String,
    account_id: String,
    folder_id: Option<String>,
    remote: bool,
) -> Result<Draft, IpcError> {
    Ok(state
        .mail
        .open_draft_item(&id, &account_id, folder_id.as_deref(), remote)
        .await?)
}

#[tauri::command]
pub async fn delete_draft_item(
    state: State<'_, AppState>,
    id: String,
    account_id: String,
    folder_id: Option<String>,
    remote: bool,
) -> Result<(), IpcError> {
    state
        .mail
        .delete_draft_item(&id, &account_id, folder_id.as_deref(), remote)?;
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
pub fn get_draft_mailboxes(state: State<'_, AppState>) -> Result<Vec<DraftMailbox>, IpcError> {
    Ok(state.mail.get_draft_mailboxes()?)
}
