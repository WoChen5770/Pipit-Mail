use crate::{mail_commands::safe_filename, AppState};
use pipit_core::i18n;
use pipit_core::{
    compose::{
        ComposeAsset, ComposeFile, Draft, DraftEditSession, DraftEditor, Outgoing, QueuedSend,
        MAX_COMPOSE_ATTACHMENT_BYTES,
    },
    error::IpcError,
    signatures::{self, AccountSignature},
    CoreError,
};
use std::{fs::File, io::Read};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

async fn run_blocking<T: Send + 'static>(
    work: impl FnOnce() -> pipit_core::Result<T> + Send + 'static,
) -> Result<T, IpcError> {
    Ok(tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "写信数据操作异常中断，请重试",
                    "Could not complete the compose operation. Try again.",
                )
                .into(),
            )
        })??)
}

#[tauri::command]
pub async fn list_account_signatures(
    state: State<'_, AppState>,
) -> Result<Vec<AccountSignature>, IpcError> {
    let db = state.database.clone();
    run_blocking(move || signatures::list_dedicated(&db)).await
}

#[tauri::command]
pub async fn save_account_signature(
    state: State<'_, AppState>,
    account_id: String,
    html: String,
) -> Result<Option<AccountSignature>, IpcError> {
    let db = state.database.clone();
    run_blocking(move || signatures::save_dedicated(&db, &account_id, html)).await
}

#[tauri::command]
pub async fn get_global_signature(state: State<'_, AppState>) -> Result<String, IpcError> {
    let db = state.database.clone();
    run_blocking(move || signatures::global(&db)).await
}

#[tauri::command]
pub async fn save_global_signature(
    state: State<'_, AppState>,
    html: String,
) -> Result<String, IpcError> {
    let db = state.database.clone();
    run_blocking(move || signatures::save_global(&db, html)).await
}

#[tauri::command]
pub async fn list_drafts(
    state: State<'_, AppState>,
    account_id: Option<String>,
) -> Result<Vec<Draft>, IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.drafts(account_id.as_deref())).await
}

#[tauri::command]
pub async fn save_draft(
    state: State<'_, AppState>,
    draft: Draft,
    immediate: bool,
    session_id: String,
) -> Result<(), IpcError> {
    let mail = state.mail.clone();
    let account_id = draft.account_id.clone();
    run_blocking(move || mail.save_session_draft(&draft, &session_id, immediate)).await?;
    if immediate {
        state.mail.wake(Some(&account_id)).await;
    }
    Ok(())
}

#[tauri::command]
pub async fn delete_draft(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.delete_draft(&id)).await
}

#[tauri::command]
pub async fn begin_draft_edit(
    state: State<'_, AppState>,
    draft: Draft,
) -> Result<DraftEditSession, IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.begin_draft_edit(&draft)).await
}

#[tauri::command]
pub async fn finish_draft_edit(
    state: State<'_, AppState>,
    id: String,
    session_id: String,
) -> Result<(), IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.finish_draft_edit_session(&id, &session_id)).await
}

#[tauri::command]
pub async fn accept_draft_edit(
    state: State<'_, AppState>,
    draft: Draft,
    session_id: String,
) -> Result<(), IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.accept_draft_edit(&draft, &session_id)).await
}

#[tauri::command]
pub async fn discard_draft_edit(
    state: State<'_, AppState>,
    id: String,
    session_id: String,
) -> Result<(), IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.discard_draft_edit(&id, &session_id)).await
}

#[tauri::command]
pub async fn list_compose_assets(
    state: State<'_, AppState>,
    compose_id: String,
) -> Result<Vec<ComposeAsset>, IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.compose_assets(&compose_id)).await
}

#[tauri::command]
pub async fn select_compose_assets(
    app: AppHandle,
    state: State<'_, AppState>,
    compose_id: String,
    account_id: String,
    inline: bool,
    asset_ids: Vec<String>,
) -> Result<Vec<ComposeAsset>, IpcError> {
    let dialog_app = app.clone();
    let files = tauri::async_runtime::spawn_blocking(move || -> pipit_core::Result<_> {
        let dialog = dialog_app.dialog().file();
        let choices = if inline {
            dialog
                .add_filter(
                    i18n::pick("图片", "Images"),
                    &["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif"],
                )
                .blocking_pick_file()
                .map(|path| vec![path])
        } else {
            dialog.blocking_pick_files()
        };
        let mut files = Vec::new();
        let mut remaining = MAX_COMPOSE_ATTACHMENT_BYTES;
        for choice in choices.unwrap_or_default() {
            let path = choice.into_path().map_err(|_| {
                CoreError::InvalidInput(i18n::pick("请选择本地文件", "Choose a local file").into())
            })?;
            let mut bytes = Vec::new();
            File::open(&path)
                .and_then(|file| file.take(remaining + 1).read_to_end(&mut bytes))
                .map_err(CoreError::from)?;
            remaining = remaining.checked_sub(bytes.len() as u64).ok_or_else(|| {
                CoreError::InvalidInput(
                    i18n::pick(
                        "附件合计大小上限为 25 MB",
                        "Attachments can total up to 25 MiB",
                    )
                    .into(),
                )
            })?;
            let name = safe_filename(
                &path.file_name().unwrap_or_default().to_string_lossy(),
                "attachment",
            );
            let mime =
                infer::get(&bytes).map_or("application/octet-stream", |data| data.mime_type());
            files.push((name, mime, bytes));
        }
        Ok(files)
    })
    .await
    .map_err(|_| {
        CoreError::Internal(
            i18n::pick(
                "无法读取所选附件，请重试",
                "Could not read selected files. Try again.",
            )
            .into(),
        )
    })??;
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let mail = state.mail.clone();
    Ok(tauri::async_runtime::spawn_blocking(move || {
        let compose_files: Vec<_> = files
            .iter()
            .map(|(filename, mime_type, bytes)| ComposeFile {
                filename,
                mime_type,
                inline,
                bytes,
            })
            .collect();
        mail.import_compose_assets(&compose_id, &account_id, &asset_ids, &compose_files)
    })
    .await
    .map_err(|_| {
        CoreError::Internal(
            i18n::pick(
                "无法导入所选附件，请重试",
                "Could not import selected files. Try again.",
            )
            .into(),
        )
    })??)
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
pub async fn queue_send(
    state: State<'_, AppState>,
    draft: Draft,
    session_id: String,
) -> Result<QueuedSend, IpcError> {
    let hold_seconds = state
        .preferences
        .lock()
        .map_err(|_| {
            CoreError::Internal(
                i18n::pick("设置锁不可用", "Settings are temporarily unavailable").into(),
            )
        })?
        .undo_send_seconds;
    let hold_seconds = u8::try_from(hold_seconds).unwrap_or(15);
    let mail = state.mail.clone();
    Ok(tauri::async_runtime::spawn_blocking(move || {
        mail.queue_send_with_hold(&draft, Some(&session_id), hold_seconds)
    })
    .await
    .map_err(|_| {
        CoreError::Internal(
            i18n::pick(
                "无法将邮件加入发件箱，请重试",
                "Could not queue the message. Try again.",
            )
            .into(),
        )
    })??)
}

#[tauri::command]
pub fn undo_held_send(state: State<'_, AppState>, id: String) -> Result<DraftEditor, IpcError> {
    Ok(state.mail.draft_editor(state.mail.undo_held_send(&id)?)?)
}

#[tauri::command]
pub fn send_held_now(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    Ok(state.mail.send_held_now(&id)?)
}

#[tauri::command]
pub fn send_all_held_now(state: State<'_, AppState>) -> Result<usize, IpcError> {
    Ok(state.mail.send_all_held_now()?)
}

#[tauri::command]
pub fn revert_all_held_to_drafts(state: State<'_, AppState>) -> Result<usize, IpcError> {
    Ok(state.mail.revert_all_held_to_drafts()?)
}

#[tauri::command]
pub async fn list_outbox(state: State<'_, AppState>) -> Result<Vec<Outgoing>, IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.outbox()).await
}

#[tauri::command]
pub async fn retry_outbox(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.retry_outgoing(&id)).await
}

#[tauri::command]
pub async fn edit_outbox(state: State<'_, AppState>, id: String) -> Result<DraftEditor, IpcError> {
    let mail = state.mail.clone();
    run_blocking(move || mail.draft_editor(mail.edit_outgoing(&id)?)).await
}
