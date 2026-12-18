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
pub async fn list_attachments(
    state: State<'_, AppState>,
    request: AttachmentQuery,
) -> Result<Vec<AttachmentEntry>, IpcError> {
    let mail = state.mail.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || mail.attachments(&request))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法读取附件列表，请重试",
                        "Could not load attachments. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[derive(Serialize)]
pub struct Preview {
    mime_type: String,
    url: String,
}

async fn load_attachment_entry(state: &AppState, id: &str) -> Result<AttachmentEntry, IpcError> {
    let mail = state.mail.clone();
    let id = id.to_owned();
    Ok(
        tauri::async_runtime::spawn_blocking(move || mail.attachment(&id))
            .await
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "无法读取附件信息，请重试",
                        "Could not load attachment details. Try again.",
                    )
                    .into(),
                )
            })??,
    )
}

#[tauri::command]
pub async fn preview_attachment(
    state: State<'_, AppState>,
    id: String,
) -> Result<Preview, IpcError> {
    let entry = load_attachment_entry(&state, &id).await?;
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
    let entry = load_attachment_entry(&state, &id).await?;
    let filename = safe_filename(&entry.filename, "attachment");
    let dialog_app = app.clone();
    let Some(destination) = tauri::async_runtime::spawn_blocking(move || {
        dialog_app
            .dialog()
            .file()
            .set_file_name(filename)
            .blocking_save_file()
    })
    .await
    .map_err(|_| {
        CoreError::Internal(i18n::pick("无法打开保存对话框", "Could not open save dialog").into())
    })?
    else {
        return Ok(false);
    };
    let path = destination.into_path().map_err(|_| {
        CoreError::InvalidInput(i18n::pick("请选择本地文件路径", "Choose a local file path").into())
    })?;
    let entry = state.mail.download_attachment(&id).await?;
    let mail = state.mail.clone();
    tauri::async_runtime::spawn_blocking(move || mail.save_cached_attachment(&entry, &path))
        .await
        .map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "保存附件任务异常中断",
                    "Saving the attachment was interrupted",
                )
                .into(),
            )
        })??;
    Ok(true)
}

fn is_dangerous_executable(filename: &str) -> bool {
    let Some(ext) = std::path::Path::new(filename)
        .extension()
        .and_then(|value| value.to_str())
    else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "exe"
            | "bat"
            | "cmd"
            | "com"
            | "msi"
            | "msp"
            | "scr"
            | "pif"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "ps1"
            | "ps1xml"
            | "psc1"
            | "hta"
            | "lnk"
            | "reg"
            | "inf"
            | "cpl"
            | "msc"
            | "jar"
            | "app"
            | "command"
            | "pkg"
            | "dmg"
            | "sh"
            | "bash"
            | "zsh"
            | "workflow"
            | "action"
            | "scpt"
            | "scptd"
            | "applescript"
            | "terminal"
            | "webloc"
            | "inetloc"
            | "mobileconfig"
            | "mpkg"
            | "dylib"
            | "chm"
            | "iso"
            | "img"
            | "vhd"
            | "vhdx"
            | "msix"
            | "msixbundle"
            | "appx"
            | "appxbundle"
            | "url"
            | "scf"
            | "dll"
            | "ocx"
            | "py"
            | "pyw"
            | "apk"
            | "deb"
            | "rpm"
    )
}

#[tauri::command]
pub async fn open_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), IpcError> {
    let entry = load_attachment_entry(&state, &id).await?;
    let filename = safe_filename(&entry.filename, "attachment");
    if is_dangerous_executable(&filename) {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "出于安全考虑，不能直接打开可执行或脚本类附件，请先保存到本地确认后再手动打开",
                "For security, executable or script attachments cannot be opened directly. Save the file and inspect it before opening.",
            )
            .into(),
        )
        .into());
    }
    let entry = state.mail.download_attachment(&id).await?;
    let directory = state
        .paths
        .root
        .join("opened_attachments")
        .join(uuid::Uuid::new_v4().to_string());
    let path = directory.join(filename);
    let mail = state.mail.clone();
    let write_path = path.clone();
    tauri::async_runtime::spawn_blocking(move || -> pipit_core::Result<()> {
        std::fs::create_dir_all(&directory)?;
        mail.save_cached_attachment(&entry, &write_path)
    })
    .await
    .map_err(|_| {
        CoreError::Internal(
            i18n::pick(
                "准备打开附件任务异常中断",
                "Preparing the attachment was interrupted",
            )
            .into(),
        )
    })??;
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
