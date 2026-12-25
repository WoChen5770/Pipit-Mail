use pipit_core::{error::IpcError, i18n, CoreError};
use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;

fn autostart_error(error: tauri_plugin_autostart::Error) -> IpcError {
    CoreError::Internal(i18n::format!(
        "无法访问系统自启动设置：{error}",
        "Could not access system startup settings: {error}"
    ))
    .into()
}

#[tauri::command]
pub async fn get_autostart_enabled(app: AppHandle) -> Result<bool, IpcError> {
    app.autolaunch().is_enabled().map_err(autostart_error)
}

#[tauri::command]
pub async fn set_autostart_enabled(app: AppHandle, enabled: bool) -> Result<bool, IpcError> {
    let manager = app.autolaunch();
    if enabled {
        manager.enable().map_err(autostart_error)?;
    } else {
        manager.disable().map_err(autostart_error)?;
    }
    manager.is_enabled().map_err(autostart_error)
}
