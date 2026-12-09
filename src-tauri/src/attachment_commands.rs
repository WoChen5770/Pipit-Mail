use crate::{mail_commands::safe_filename, AppState};
use pipit_core::i18n;
use pipit_core::{
    attachments::{AttachmentEntry, AttachmentQuery},
    error::IpcError,
    CoreError,
};
use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
pub fn list_attachments(
    state: State<'_, AppState>,
    request: AttachmentQuery,
) -> Result<Vec<AttachmentEntry>, IpcError> {
    Ok(state.mail.attachments(&request)?)
}

#[derive(Serialize)]
pub struct Preview {
    mime_type: String,
    url: String,
}

#[tauri::command]
pub async fn preview_attachment(
    state: State<'_, AppState>,
    id: String,
) -> Result<Preview, IpcError> {
    let entry = state.mail.attachment(&id)?;
    let mime = entry
        .preview_type()
        .ok_or_else(|| {
            CoreError::InvalidInput(
                i18n::pick(
                    "此格式可用系统应用打开",
                    "Open this file format with a system app",
                )
                .into(),
            )
        })?
        .to_owned();
    if entry.size > 25 * 1024 * 1024 {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "请选择用系统应用打开此大附件",
                "Open this large attachment with a system app",
            )
            .into(),
        )
        .into());
    }
    state.mail.download_attachment(&id).await?;
    let origin = if cfg!(target_os = "windows") {
        "http://pipit-cid.localhost"
    } else {
        "pipit-cid://localhost"
    };
    Ok(Preview {
        mime_type: mime,
        url: format!("{origin}/attachment/{id}"),
    })
}

#[tauri::command]
pub async fn save_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<bool, IpcError> {
    let entry = state.mail.attachment(&id)?;
    let filename = safe_filename(&entry.filename, "attachment");
    let Some(destination) = app
        .dialog()
        .file()
        .set_file_name(filename)
        .blocking_save_file()
    else {
        return Ok(false);
    };
    let path = destination.into_path().map_err(|_| {
        CoreError::InvalidInput(i18n::pick("请选择本地文件路径", "Choose a local file path").into())
    })?;
    let entry = state.mail.download_attachment(&id).await?;
    state.mail.save_cached_attachment(&entry, &path)?;
    Ok(true)
}

#[tauri::command]
pub async fn open_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), IpcError> {
    let entry = state.mail.download_attachment(&id).await?;
    let directory = state
        .paths
        .root
        .join("opened_attachments")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&directory).map_err(CoreError::from)?;
    let path = directory.join(safe_filename(&entry.filename, "attachment"));
    state.mail.save_cached_attachment(&entry, &path)?;
    app.opener()
        .open_path(path.to_string_lossy().into_owned(), None::<&str>)
        .map_err(|_| {
            CoreError::InvalidInput(i18n::pick("无法用系统应用打开此文件，请保存后手动打开", "Could not open this file with a system app. Save the file and open it manually.").into())
        })?;
    Ok(())
}

pub fn cleanup_opened(state: &AppState) {
    let path = state.paths.root.join("opened_attachments");
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if uuid::Uuid::parse_str(&entry.file_name().to_string_lossy()).is_err() {
            continue;
        }
        let metadata = entry.metadata().ok();
        let expired = metadata
            .as_ref()
            .and_then(|value| value.modified().ok())
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age.as_secs() > 7 * 86400);
        if expired && entry.file_type().is_ok_and(|ty| ty.is_dir()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
