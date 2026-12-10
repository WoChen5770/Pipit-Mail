#[cfg(target_os = "macos")]
mod macos_notifications;
mod todo_reminders;
#[cfg(target_os = "windows")]
mod windows_todo_notifications;

pub(crate) use todo_reminders::{start as start_todo_reminders, TodoWake};

use crate::AppState;
use pipit_core::{
    error::IpcError,
    events::{CoreEvent, MailNotice, EVENT_NAME},
    i18n, mailbox, CoreError,
};
use std::{
    sync::{
        atomic::{AtomicU64, AtomicU8, Ordering},
        Mutex,
    },
    time::Duration,
};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, RunEvent, Window, WindowEvent,
};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, oneshot};

const TRAY_ID: &str = "mail";
const EXIT_RUNNING: u8 = 0;
const EXIT_FLUSHING: u8 = 1;
const EXIT_READY: u8 = 2;
const PREPARE_QUIT: &str = "pipit:prepare-quit";
const QUIT_FAILED: &str = "pipit:quit-failed";

type QuitReply = Result<bool, String>;

struct PendingQuit {
    id: u64,
    reply: oneshot::Sender<QuitReply>,
    operation: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub(crate) struct QuitPreparation {
    sequence: AtomicU64,
    pending: Mutex<Option<PendingQuit>>,
}

impl QuitPreparation {
    fn begin(
        &self,
    ) -> Result<(u64, oneshot::Receiver<()>, oneshot::Receiver<QuitReply>), CoreError> {
        let id = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, response) = oneshot::channel();
        let (operation, started) = oneshot::channel();
        *self.pending.lock().map_err(|_| quit_state_error())? = Some(PendingQuit {
            id,
            reply,
            operation: Some(operation),
        });
        Ok((id, started, response))
    }

    fn start_operation(&self, id: u64) -> Result<(), CoreError> {
        let mut pending = self.pending.lock().map_err(|_| quit_state_error())?;
        if let Some(active) = pending.as_mut().filter(|active| active.id == id) {
            if let Some(operation) = active.operation.take() {
                let _ = operation.send(());
            }
        }
        Ok(())
    }

    fn take(&self, id: u64) -> Result<Option<PendingQuit>, CoreError> {
        let mut pending = self.pending.lock().map_err(|_| quit_state_error())?;
        Ok(if pending.as_ref().is_some_and(|active| active.id == id) {
            pending.take()
        } else {
            None
        })
    }
}

fn quit_state_error() -> CoreError {
    CoreError::Internal(
        i18n::pick(
            "暂时无法确认草稿保存状态，请重试退出",
            "Could not verify that your draft was saved. Try quitting again.",
        )
        .into(),
    )
}

#[tauri::command]
pub fn begin_quit_operation(
    state: tauri::State<'_, AppState>,
    request_id: u64,
) -> Result<(), IpcError> {
    Ok(state.quit_preparation.start_operation(request_id)?)
}

#[tauri::command]
pub fn complete_quit_preparation(
    state: tauri::State<'_, AppState>,
    request_id: u64,
    error: Option<String>,
    cancelled: Option<bool>,
) -> Result<(), IpcError> {
    if let Some(pending) = state.quit_preparation.take(request_id)? {
        let _ = pending
            .reply
            .send(error.map_or(Ok(!cancelled.unwrap_or(false)), Err));
    }
    Ok(())
}

async fn prepare_quit(app: &AppHandle, preparation: &QuitPreparation) -> QuitReply {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(true);
    };
    #[derive(Clone, serde::Serialize)]
    struct Request {
        request_id: u64,
    }
    focus(app);
    let (request_id, started, mut reply) =
        preparation.begin().map_err(|error| error.to_string())?;
    let outcome = match window.emit(PREPARE_QUIT, Request { request_id }) {
        Ok(()) => tokio::select! {
            result = &mut reply => result.unwrap_or_else(|_| Err(i18n::pick("写信窗口未确认关闭，请重试退出。", "The composer did not confirm that it closed. Try quitting again.").into())),
            _ = started => match tokio::time::timeout(Duration::from_secs(12), &mut reply).await {
                Ok(Ok(result)) => result,
                _ => Err(i18n::pick("写信窗口未确认本机保存或撤销。请检查草稿后重试退出。", "The composer did not confirm saving or discarding the draft. Check the draft and try quitting again.").into()),
            },
            _ = tokio::time::sleep(Duration::from_secs(5)) => Err(i18n::pick("写信窗口响应超时，请检查草稿后重试退出。", "The composer did not respond in time. Check the draft and try quitting again.").into()),
        },
        Err(_) => Err(i18n::pick(
            "无法请求写信窗口保存草稿，请重试退出。",
            "Could not ask the composer to save the draft. Try quitting again.",
        )
        .into()),
    };
    let _ = preparation.take(request_id);
    outcome
}

struct TrayStatus {
    open: MenuItem<tauri::Wry>,
    status: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
    base: Image<'static>,
    unread: Image<'static>,
    count: AtomicU64,
}

fn tray_status_text(count: u64) -> String {
    if count == 0 {
        i18n::pick("收件箱无未读邮件", "No unread mail in Inbox").into()
    } else {
        i18n::format!("收件箱 {count} 封未读", "{count} unread in Inbox")
    }
}

fn tray_open_text() -> &'static str {
    i18n::pick("打开 Pipit Mail", "Open Pipit Mail")
}

fn tray_quit_text() -> &'static str {
    i18n::pick("退出 Pipit Mail", "Quit Pipit Mail")
}

#[cfg(all(target_os = "windows", not(debug_assertions)))]
pub fn set_windows_app_id(identifier: &str) {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SetCurrentProcessExplicitAppUserModelID(app_id: *const u16) -> i32;
    }

    // The NSIS shortcuts use the same bundle identifier for taskbar grouping.
    let app_id: Vec<u16> = identifier.encode_utf16().chain([0]).collect();
    // SAFETY: The buffer is null-terminated and remains valid for the call.
    let result = unsafe { SetCurrentProcessExplicitAppUserModelID(app_id.as_ptr()) };
    if result < 0 {
        eprintln!("Could not set the Windows application ID ({result:#010x})");
    }
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    app.set_menu(Menu::default(app)?)?;

    let base = tauri::include_image!("icons/64x64.png");
    let unread = unread_icon(&base);
    let count = mailbox::folders(&app.state::<AppState>().database)?.inbox_unread;
    let text = tray_status_text(count);
    let open = MenuItem::with_id(app, "tray-open", tray_open_text(), true, None::<&str>)?;
    let status = MenuItem::with_id(app, "tray-unread", &text, false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "tray-quit", tray_quit_text(), true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &status, &separator, &quit])?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(if count == 0 {
            base.clone()
        } else {
            unread.clone()
        })
        .tooltip(format!("Pipit Mail · {text}"))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray-open" => focus(app),
            "tray-quit" => quit_app(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                focus(tray.app_handle());
            }
        })
        .build(app)?;
    app.manage(TrayStatus {
        open,
        status,
        quit,
        base,
        unread,
        count: AtomicU64::new(count),
    });

    #[cfg(target_os = "macos")]
    if macos_notifications::install(app) {
        return Ok(());
    }

    let handle = app.clone();
    app.notification().on_action(move |action| {
        if action.action_id() != "tap" && action.action_id() != "open" {
            return;
        }
        if let Some(todo_id) = action
            .notification()
            .and_then(|notification| notification.extra().get("todo_id"))
            .and_then(|value| value.as_str())
        {
            open_todo_from_notification(&handle, todo_id.to_owned());
            return;
        }
        let message_id = action
            .notification()
            .and_then(|notification| notification.extra().get("message_id"))
            .and_then(|value| value.as_str())
            .map(str::to_owned);
        open_from_notification(&handle, message_id);
    })?;
    Ok(())
}

fn open_from_notification(app: &AppHandle, message_id: Option<String>) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        focus(&handle);
        if let Some(message_id) = message_id {
            let _ = handle.emit(EVENT_NAME, CoreEvent::OpenMessage { message_id });
        }
    });
}

fn open_todo_from_notification(app: &AppHandle, todo_id: String) {
    let state = app.state::<AppState>();
    if let Ok(mut pending) = state.todos.activation.lock() {
        *pending = Some(todo_id.clone());
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        focus(&handle);
        let _ = handle.emit_to("main", EVENT_NAME, CoreEvent::OpenTodo { todo_id });
    });
}

fn focus(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn unread_icon(base: &Image<'_>) -> Image<'static> {
    let width = base.width();
    let height = base.height();
    let mut bytes = base.rgba().to_vec();
    let radius = width.min(height) / 6;
    let outer = i64::from(radius.max(1));
    let inner = (outer - 1).max(1);
    let cx = i64::from(width) - outer - 1;
    let cy = outer + 1;
    for y in 0..height {
        for x in 0..width {
            let distance = (i64::from(x) - cx).pow(2) + (i64::from(y) - cy).pow(2);
            if distance <= outer.pow(2) {
                let index = ((y * width + x) * 4) as usize;
                let color = if distance <= inner.pow(2) {
                    [229, 109, 83, 255]
                } else {
                    [255, 250, 243, 255]
                };
                bytes[index..index + 4].copy_from_slice(&color);
            }
        }
    }
    Image::new_owned(bytes, width, height)
}

pub fn update_tray(app: &AppHandle, count: u64) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let (Some(state), Some(tray)) =
            (handle.try_state::<TrayStatus>(), handle.tray_by_id(TRAY_ID))
        else {
            return;
        };
        if state.count.swap(count, Ordering::Relaxed) == count {
            return;
        }
        let text = tray_status_text(count);
        let _ = state.status.set_text(&text);
        let _ = tray.set_tooltip(Some(format!("Pipit Mail · {text}")));
        let _ = tray.set_icon(Some(if count == 0 {
            state.base.clone()
        } else {
            state.unread.clone()
        }));
    });
}

pub fn refresh_tray_language(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let (Some(state), Some(tray)) =
            (handle.try_state::<TrayStatus>(), handle.tray_by_id(TRAY_ID))
        else {
            return;
        };
        let _ = state.open.set_text(tray_open_text());
        let _ = state.quit.set_text(tray_quit_text());
        let text = tray_status_text(state.count.load(Ordering::Relaxed));
        let _ = state.status.set_text(&text);
        let _ = tray.set_tooltip(Some(format!("Pipit Mail · {text}")));
    });
}

pub fn notifications(app: &AppHandle) -> mpsc::UnboundedSender<Vec<MailNotice>> {
    let (push, mut queue) = mpsc::unbounded_channel::<Vec<MailNotice>>();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        const MAX_NOTIFICATION_BATCH: usize = 500;
        while let Some(mut batch) = queue.recv().await {
            let mut overflow = 0usize;
            if batch.len() > MAX_NOTIFICATION_BATCH {
                overflow = batch.len() - MAX_NOTIFICATION_BATCH;
                batch.truncate(MAX_NOTIFICATION_BATCH);
            }
            let until = tokio::time::Instant::now() + Duration::from_millis(1500);
            while let Ok(Some(more)) = tokio::time::timeout_at(until, queue.recv()).await {
                let remaining = MAX_NOTIFICATION_BATCH.saturating_sub(batch.len());
                if remaining > 0 {
                    let take = more.len().min(remaining);
                    overflow = overflow.saturating_add(more.len() - take);
                    batch.extend(more.into_iter().take(take));
                } else {
                    overflow = overflow.saturating_add(more.len());
                }
            }
            let state = handle.state::<AppState>();
            if state.exit.load(Ordering::Acquire) != EXIT_RUNNING
                || state
                    .preferences
                    .lock()
                    .map_or(true, |settings| settings.notifications_muted)
            {
                continue;
            }
            let accounts_store = state.accounts.clone();
            let accounts = tauri::async_runtime::spawn_blocking(move || accounts_store.list())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            batch.retain(|notice| {
                accounts.iter().any(|entry| {
                    entry.id == notice.account_id && entry.settings.enabled && !entry.settings.muted
                })
            });
            let Some(first) = batch.first() else {
                continue;
            };
            let total = batch.len().saturating_add(overflow);
            let title = if total == 1 {
                if first.sender.is_empty() {
                    "Pipit Mail".to_owned()
                } else {
                    first.sender.chars().take(120).collect()
                }
            } else {
                i18n::format!(
                    "Pipit Mail · {} 封新邮件",
                    "Pipit Mail · {} new messages",
                    total
                )
            };
            let title: String = title.chars().filter(|c| !c.is_control()).collect();
            let body = if first.subject.trim().is_empty() {
                i18n::pick("无主题", "No subject").into()
            } else {
                first
                    .subject
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(150)
                    .collect::<String>()
            };
            show_notification(&handle, title, body, Some(first.message_id.clone())).await;
        }
    });
    push
}

async fn show_notification(
    app: &AppHandle,
    title: String,
    body: String,
    message_id: Option<String>,
) {
    #[cfg(target_os = "macos")]
    if macos_notifications::active(app) {
        let identifier = message_id.as_ref().map_or_else(
            || "pipit:tray".to_owned(),
            |id| format!("{}{id}", macos_notifications::MAIL_PREFIX),
        );
        if let Err(error) = macos_notifications::send(app, identifier, title, body).await {
            eprintln!("Failed to submit a macOS notification: {error}");
        }
        return;
    }

    let mut notification = app.notification().builder().title(title).body(body);
    if let Some(message_id) = message_id {
        notification = notification.extra("message_id", message_id);
    }
    let _ = notification.show();
}

#[tauri::command]
pub async fn test_desktop_notification(app: AppHandle) -> Result<bool, IpcError> {
    #[cfg(target_os = "macos")]
    {
        macos_notifications::send(
            &app,
            macos_notifications::TEST_ID.into(),
            i18n::pick("Pipit Mail 测试通知", "Pipit Mail · Test Notification").into(),
            i18n::pick(
                "新邮件通知测试。",
                "This is a test of new mail notifications.",
            )
            .into(),
        )
        .await
        .map_err(|error| CoreError::InvalidInput(error).into())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err(CoreError::InvalidInput(
            i18n::pick(
                "请在 macOS 版 Pipit Mail 中测试通知。",
                "Test notifications in Pipit Mail for macOS.",
            )
            .into(),
        )
        .into())
    }
}

pub fn window_event(window: &Window, event: &WindowEvent) {
    if window.label() != "main" {
        return;
    }
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    let state = window.state::<AppState>();
    if state.exit.load(Ordering::Acquire) == EXIT_READY {
        return;
    }
    api.prevent_close();
    if state.exit.load(Ordering::Acquire) != EXIT_RUNNING {
        return;
    }
    let (hide, hint) = if let Ok(mut settings) = state.preferences.lock() {
        let hint = settings.close_to_tray && !settings.close_to_tray_hint_shown;
        if hint {
            settings.close_to_tray_hint_shown = true;
            let _ = state.paths.save_preferences(&settings);
        }
        (settings.close_to_tray, hint)
    } else {
        (false, false)
    };
    if hide {
        let _ = window.hide();
        if hint {
            let _ = window.emit(EVENT_NAME, CoreEvent::PreferencesChanged);
            let app = window.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                show_notification(
                    &app,
                    i18n::pick(
                        "Pipit Mail 仍在后台运行",
                        "Pipit Mail is running in the background",
                    )
                    .into(),
                    i18n::pick(
                        "从系统托盘重新打开，或选择退出停止同步。",
                        "Reopen Pipit Mail from the system tray, or choose Quit to stop syncing.",
                    )
                    .into(),
                    None,
                )
                .await;
            });
        }
    } else {
        quit_app(window.app_handle());
    }
}

fn quit_app(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state
        .exit
        .compare_exchange(
            EXIT_RUNNING,
            EXIT_FLUSHING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        focus(app);
        return;
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = handle.state::<AppState>();
        match prepare_quit(&handle, &state.quit_preparation).await {
            Ok(true) => {}
            result => {
                state.exit.store(EXIT_RUNNING, Ordering::Release);
                focus(&handle);
                if let Err(message) = result {
                    let _ = handle.emit_to("main", QUIT_FAILED, message);
                }
                return;
            }
        }
        todo_reminders::stop(&state).await;
        state.mail.shutdown().await;
        let _ = state.search.shutdown().await;
        let _ = state.database.checkpoint();
        state.exit.store(EXIT_READY, Ordering::Release);
        handle.exit(0);
    });
}

pub fn run_event(app: &AppHandle, event: RunEvent) {
    match event {
        RunEvent::ExitRequested { api, .. } => {
            if app
                .try_state::<AppState>()
                .is_some_and(|state| state.exit.load(Ordering::Acquire) != EXIT_READY)
            {
                api.prevent_exit();
                quit_app(app);
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => focus(app),
        _ => {}
    }
}

pub fn exit_state() -> AtomicU8 {
    AtomicU8::new(EXIT_RUNNING)
}

#[cfg(test)]
mod tests {
    use super::QuitPreparation;

    #[test]
    fn quit_preparation_ignores_late_replies_from_a_previous_attempt() {
        let preparation = QuitPreparation::default();
        let (first, _, mut expired) = preparation.begin().unwrap();
        drop(preparation.take(first).unwrap().unwrap());
        assert!(expired.try_recv().is_err());

        let (second, mut started, mut current) = preparation.begin().unwrap();
        assert_ne!(first, second);
        assert!(preparation.take(first).unwrap().is_none());
        assert!(started.try_recv().is_err());
        preparation.start_operation(first).unwrap();
        assert!(started.try_recv().is_err());
        preparation.start_operation(second).unwrap();
        assert_eq!(started.try_recv().unwrap(), ());
        preparation
            .take(second)
            .unwrap()
            .unwrap()
            .reply
            .send(Ok(true))
            .unwrap();
        assert_eq!(current.try_recv().unwrap(), Ok(true));
    }
}
