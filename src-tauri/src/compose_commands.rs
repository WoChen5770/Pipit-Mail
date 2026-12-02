use crate::{mail_commands::safe_filename, AppState};
use pipit_core::{
    compose::{ComposeAsset, Draft, Outgoing},
    error::IpcError,
    signatures::{self, AccountSignature},
    CoreError,
};
use std::{fs::File, io::Read};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

#[tauri::command]
pub fn list_account_signatures(
    state: State<'_, AppState>,
) -> Result<Vec<AccountSignature>, IpcError> {
    Ok(signatures::list_dedicated(&state.database)?)
}

#[tauri::command]
pub fn save_account_signature(
    state: State<'_, AppState>,
    account_id: String,
    html: String,
) -> Result<Option<AccountSignature>, IpcError> {
    Ok(signatures::save_dedicated(
        &state.database,
        &account_id,
        html,
    )?)
}

#[tauri::command]
pub fn get_global_signature(state: State<'_, AppState>) -> Result<String, IpcError> {
    Ok(signatures::global(&state.database)?)
}

#[tauri::command]
pub fn save_global_signature(state: State<'_, AppState>, html: String) -> Result<String, IpcError> {
    Ok(signatures::save_global(&state.database, html)?)
}

#[tauri::command]
pub fn list_drafts(
    state: State<'_, AppState>,
    account_id: Option<String>,
) -> Result<Vec<Draft>, IpcError> {
    Ok(state.mail.drafts(account_id.as_deref())?)
}

#[tauri::command]
pub async fn save_draft(
    state: State<'_, AppState>,
    draft: Draft,
    immediate: bool,
) -> Result<(), IpcError> {
    state.mail.save_draft(&draft, immediate)?;
    if immediate {
        state.mail.wake(Some(&draft.account_id)).await;
    }
    Ok(())
}

#[tauri::command]
pub fn delete_draft(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    Ok(state.mail.delete_draft(&id)?)
}

#[tauri::command]
pub fn list_compose_assets(
    state: State<'_, AppState>,
    compose_id: String,
) -> Result<Vec<ComposeAsset>, IpcError> {
    Ok(state.mail.compose_assets(&compose_id)?)
}

#[tauri::command]
pub async fn select_compose_assets(
    app: AppHandle,
    state: State<'_, AppState>,
    compose_id: String,
    account_id: String,
    inline: bool,
) -> Result<Vec<ComposeAsset>, IpcError> {
    let dialog = app.dialog().file();
    let choices = if inline {
        dialog
            .add_filter(
                "图片",
                &["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif"],
            )
            .blocking_pick_file()
            .map(|path| vec![path])
    } else {
        dialog.blocking_pick_files()
    };
    let mut assets = Vec::new();
    for choice in choices.unwrap_or_default() {
        let path = choice
            .into_path()
            .map_err(|_| CoreError::InvalidInput("请选择本地文件".into()))?;
        let mut bytes = Vec::new();
        File::open(&path)
            .and_then(|file| file.take(25 * 1024 * 1024 + 1).read_to_end(&mut bytes))
            .map_err(CoreError::from)?;
        let name = safe_filename(
            &path.file_name().unwrap_or_default().to_string_lossy(),
            "attachment",
        );
        let mime = infer::get(&bytes).map_or("application/octet-stream", |data| data.mime_type());
        assets.push(state.mail.import_compose_asset(
            &compose_id,
            &account_id,
            &name,
            mime,
            inline,
            &bytes,
        )?);
    }
    Ok(assets)
}

#[tauri::command]
pub fn remove_compose_asset(
    state: State<'_, AppState>,
    compose_id: String,
    id: String,
) -> Result<(), IpcError> {
    Ok(state.mail.remove_compose_asset(&compose_id, &id)?)
}

#[tauri::command]
pub async fn queue_send(state: State<'_, AppState>, draft: Draft) -> Result<(), IpcError> {
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || mail.queue_send(&draft))
            .await
            .map_err(|_| CoreError::Internal("无法将邮件加入发件箱，请重试".into()))??,
    )
}

#[tauri::command]
pub fn list_outbox(state: State<'_, AppState>) -> Result<Vec<Outgoing>, IpcError> {
    Ok(state.mail.outbox()?)
}

#[tauri::command]
pub fn retry_outbox(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    Ok(state.mail.retry_outgoing(&id)?)
}

#[tauri::command]
pub fn edit_outbox(state: State<'_, AppState>, id: String) -> Result<Draft, IpcError> {
    Ok(state.mail.edit_outgoing(&id)?)
}
