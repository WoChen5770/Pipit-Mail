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
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Mutex,
    },
    time::Duration,
};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, RunEvent, WebviewWindow, Window, WindowEvent,
};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, oneshot};

const TRAY_ID: &str = "mail";
const EXIT_RUNNING: u8 = 0;
const EXIT_FLUSHING: u8 = 1;
const EXIT_READY: u8 = 2;
const PREPARE_QUIT: &str = "pipit:prepare-quit";
const QUIT_FAILED: &str = "pipit:quit-failed";
const TRAY_IDLE_SUSPEND_DELAY: Duration = Duration::from_secs(30);
const INITIAL_REVEAL_FALLBACK_DELAY: Duration = Duration::from_millis(1200);
const MAX_DEFERRED_DIGEST_IDS: usize = 64;
const NOTIFICATION_QUIET_PERIOD: Duration = Duration::from_secs(3);
const NOTIFICATION_MAX_DELAY: Duration = Duration::from_secs(15);

#[derive(Default)]
struct DeferredEvents {
    mail_changed: bool,
    accounts_changed: bool,
    contacts_changed: bool,
    todos_changed: bool,
    preferences_changed: bool,
    email_ai_settings_changed: bool,
    digest_cache_cleared: bool,
    digest_changed_ids: HashSet<String>,
    sync_status: HashMap<String, CoreEvent>,
}

impl DeferredEvents {
    fn record(&mut self, event: &CoreEvent) -> bool {
        match event {
            CoreEvent::MailChanged { .. } => {
                self.mail_changed = true;
                true
            }
            CoreEvent::AccountsChanged => {
                self.accounts_changed = true;
                true
            }
            CoreEvent::ContactsChanged => {
                self.contacts_changed = true;
                true
            }
            CoreEvent::TodosChanged => {
                self.todos_changed = true;
                true
            }
            CoreEvent::PreferencesChanged => {
                self.preferences_changed = true;
                true
            }
            CoreEvent::EmailAiSettingsChanged => {
                self.email_ai_settings_changed = true;
                true
            }
            CoreEvent::EmailAiDigestCacheCleared => {
                self.digest_cache_cleared = true;
                self.digest_changed_ids.clear();
                true
            }
            CoreEvent::EmailAiDigestChanged { message_id } => {
                if !self.digest_cache_cleared {
                    if self.digest_changed_ids.len() >= MAX_DEFERRED_DIGEST_IDS {
                        self.digest_cache_cleared = true;
                        self.digest_changed_ids.clear();
                    } else {
                        self.digest_changed_ids.insert(message_id.clone());
                    }
                }
                true
            }
            CoreEvent::SyncStatus { account_id, .. } => {
                self.sync_status.insert(account_id.clone(), event.clone());
                true
            }
            CoreEvent::UnreadChanged { .. } => true,
            CoreEvent::OpenMessage { .. }
            | CoreEvent::OpenTodo { .. }
            | CoreEvent::AttachmentProgress { .. }
            | CoreEvent::NewMail { .. } => false,
        }
    }

    fn take_all(&mut self) -> Vec<CoreEvent> {
        let mut events = Vec::new();
        if std::mem::take(&mut self.preferences_changed) {
            events.push(CoreEvent::PreferencesChanged);
        }
        if std::mem::take(&mut self.email_ai_settings_changed) {
            events.push(CoreEvent::EmailAiSettingsChanged);
        }
        if std::mem::take(&mut self.accounts_changed) {
            events.push(CoreEvent::AccountsChanged);
        }
        if std::mem::take(&mut self.contacts_changed) {
            events.push(CoreEvent::ContactsChanged);
        }
        if std::mem::take(&mut self.mail_changed) {
            events.push(CoreEvent::MailChanged {
                account_id: String::new(),
            });
        }
        if std::mem::take(&mut self.todos_changed) {
            events.push(CoreEvent::TodosChanged);
        }
        if std::mem::take(&mut self.digest_cache_cleared) {
            self.digest_changed_ids.clear();
            events.push(CoreEvent::EmailAiDigestCacheCleared);
        } else {
            for message_id in self.digest_changed_ids.drain() {
                events.push(CoreEvent::EmailAiDigestChanged { message_id });
            }
        }
        for (_, status) in self.sync_status.drain() {
            events.push(status);
        }
        events
    }
}

#[derive(Default)]
pub(crate) struct TraySuspendState {
    generation: AtomicU64,
    blocked: AtomicBool,
    low_memory: AtomicBool,
    webview_hidden: AtomicBool,
    suspended: AtomicBool,
    initial_reveal_done: AtomicBool,
    deferred_events: Mutex<DeferredEvents>,
}

impl TraySuspendState {
    pub(crate) fn reset_initial_reveal(&self) {
        self.initial_reveal_done.store(false, Ordering::Release);
    }

    pub(crate) fn claim_initial_reveal(&self) -> bool {
        !self.initial_reveal_done.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn is_blocked(&self) -> bool {
        self.blocked.load(Ordering::Acquire)
    }

    fn begin_hide(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn cancel_hide(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    fn should_suspend(&self, generation: u64) -> bool {
        !self.blocked.load(Ordering::Acquire)
            && self.generation.load(Ordering::Acquire) == generation
    }

    #[cfg(any(target_os = "windows", test))]
    fn mark_low_memory(&self, low: bool) {
        self.low_memory.store(low, Ordering::Release);
    }

    #[cfg(any(target_os = "windows", test))]
    fn mark_webview_hidden(&self, hidden: bool) {
        self.webview_hidden.store(hidden, Ordering::Release);
    }

    #[cfg(any(target_os = "windows", test))]
    fn mark_suspended(&self, generation: u64) -> bool {
        if !self.should_suspend(generation) {
            return false;
        }
        self.suspended.store(true, Ordering::Release);
        true
    }

    fn is_webview_suspended_or_hidden(&self) -> bool {
        self.webview_hidden.load(Ordering::Acquire) || self.suspended.load(Ordering::Acquire)
    }

    fn take_deferred_events(&self) -> Vec<CoreEvent> {
        self.deferred_events
            .lock()
            .map(|mut deferred| deferred.take_all())
            .unwrap_or_default()
    }

    #[cfg(any(target_os = "windows", test))]
    fn clear_webview_hidden(&self) -> Vec<CoreEvent> {
        self.webview_hidden.store(false, Ordering::Release);
        self.suspended.store(false, Ordering::Release);
        self.take_deferred_events()
    }

    #[cfg(any(target_os = "windows", test))]
    fn clear_suspend_flags(&self) -> Vec<CoreEvent> {
        self.low_memory.store(false, Ordering::Release);
        self.webview_hidden.store(false, Ordering::Release);
        self.suspended.store(false, Ordering::Release);
        self.take_deferred_events()
    }

    fn defer_event_if_suspended(&self, event: &CoreEvent) -> bool {
        if !self.is_webview_suspended_or_hidden() {
            return false;
        }
        let Ok(mut deferred) = self.deferred_events.lock() else {
            return false;
        };
        if !self.is_webview_suspended_or_hidden() {
            return false;
        }
        deferred.record(event)
    }

    fn resume(&self) -> (bool, Vec<CoreEvent>) {
        self.cancel_hide();
        let was_low = self.low_memory.swap(false, Ordering::AcqRel);
        let was_hidden = self.webview_hidden.swap(false, Ordering::AcqRel);
        let was_suspended = self.suspended.swap(false, Ordering::AcqRel);
        let needs_restore = was_low || was_hidden || was_suspended;
        let deferred = self.take_deferred_events();
        (needs_restore, deferred)
    }

    fn set_blocked(&self, blocked: bool) -> (bool, bool, Vec<CoreEvent>) {
        let previous = self.blocked.swap(blocked, Ordering::AcqRel);
        if blocked {
            let (needs_restore, deferred) = self.resume();
            (previous, needs_restore, deferred)
        } else {
            (previous, false, Vec::new())
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_webview {
    use super::AppState;
    use tauri::{AppHandle, Manager, WebviewWindow};
    use tokio::sync::oneshot;
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::{
            ICoreWebView2Controller, ICoreWebView2_19, ICoreWebView2_3,
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        },
        TrySuspendCompletedHandler,
    };
    use windows::core::{Interface, BOOL};

    pub(super) fn set_memory_low(window: &WebviewWindow, app: AppHandle, generation: u64) {
        let _ = window.with_webview(move |webview| {
            let Some(state) = app.try_state::<AppState>() else {
                return;
            };
            if !state.tray_suspend.should_suspend(generation) {
                return;
            }
            if app
                .get_webview_window("main")
                .is_none_or(|main| main.is_visible().unwrap_or(true))
            {
                return;
            }
            // SAFETY: Tauri executes `with_webview` on the UI thread that owns the controller.
            unsafe {
                if let Ok(core) = webview.controller().CoreWebView2() {
                    if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                        if core19
                            .SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW)
                            .is_ok()
                        {
                            state.tray_suspend.mark_low_memory(true);
                        }
                    }
                }
            }
        });
    }

    pub(super) fn suspend(window: &WebviewWindow, app: AppHandle, generation: u64) {
        let _ = window.with_webview(move |webview| {
            let Some(state) = app.try_state::<AppState>() else {
                return;
            };
            let Some(main_window) = app.get_webview_window("main") else {
                return;
            };
            if !state.tray_suspend.should_suspend(generation)
                || main_window.is_visible().unwrap_or(true)
            {
                return;
            }
            let controller = webview.controller();
            // SAFETY: Tauri executes `with_webview` on the UI thread that owns the controller.
            unsafe {
                let Ok(core) = controller.CoreWebView2() else {
                    return;
                };
                if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                    if core19
                        .SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW)
                        .is_ok()
                    {
                        state.tray_suspend.mark_low_memory(true);
                    }
                }
                let Ok(core3) = core.cast::<ICoreWebView2_3>() else {
                    return;
                };
                if controller.SetIsVisible(false).is_err() {
                    return;
                }
                state.tray_suspend.mark_webview_hidden(true);

                let callback_app = app.clone();
                let callback_controller = controller.clone();
                let handler =
                    TrySuspendCompletedHandler::create(Box::new(move |result, is_successful| {
                        let Some(state) = callback_app.try_state::<AppState>() else {
                            return Ok(());
                        };
                        let still_hidden = callback_app
                            .get_webview_window("main")
                            .is_some_and(|main| !main.is_visible().unwrap_or(true));
                        if !still_hidden || !state.tray_suspend.should_suspend(generation) {
                            restore_controller(&callback_controller);
                            let deferred = state.tray_suspend.clear_suspend_flags();
                            super::flush_deferred_events(&callback_app, deferred);
                            return Ok(());
                        }
                        if result.is_ok() && is_successful {
                            if !state.tray_suspend.mark_suspended(generation) {
                                restore_controller(&callback_controller);
                                let deferred = state.tray_suspend.clear_suspend_flags();
                                super::flush_deferred_events(&callback_app, deferred);
                            }
                        } else {
                            let _ = callback_controller.SetIsVisible(true);
                            let deferred = state.tray_suspend.clear_webview_hidden();
                            super::flush_deferred_events(&callback_app, deferred);
                        }
                        Ok(())
                    }));

                if core3.TrySuspend(&handler).is_err() {
                    let _ = controller.SetIsVisible(true);
                    let deferred = state.tray_suspend.clear_webview_hidden();
                    super::flush_deferred_events(&app, deferred);
                }
            }
        });
    }

    pub(super) fn restore(window: &WebviewWindow, done: Option<oneshot::Sender<()>>) {
        let _ = window.with_webview(move |webview| {
            // SAFETY: Tauri executes `with_webview` on the UI thread that owns the controller.
            unsafe {
                restore_controller(&webview.controller());
            }
            if let Some(done) = done {
                let _ = done.send(());
            }
        });
    }

    unsafe fn restore_controller(controller: &ICoreWebView2Controller) {
        if let Ok(core) = controller.CoreWebView2() {
            if let Ok(core3) = core.cast::<ICoreWebView2_3>() {
                let mut suspended = BOOL::default();
                if core3.IsSuspended(&mut suspended).is_err() || suspended.as_bool() {
                    let _ = core3.Resume();
                }
            }
            if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                let _ =
                    core19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
            }
        }
        let _ = controller.SetIsVisible(true);
    }
}

pub fn emit_core_event(app: &AppHandle, event: CoreEvent) {
    if let Some(state) = app.try_state::<AppState>() {
        if state.tray_suspend.defer_event_if_suspended(&event) {
            return;
        }
    }
    let _ = app.emit(EVENT_NAME, event);
}

fn flush_deferred_events(app: &AppHandle, events: Vec<CoreEvent>) {
    for event in events {
        let _ = app.emit_to("main", EVENT_NAME, event);
    }
}

fn restore_webview_if_needed(
    app: &AppHandle,
    window: &WebviewWindow,
    needs_restore: bool,
    deferred: Vec<CoreEvent>,
    done: Option<oneshot::Sender<()>>,
) {
    #[cfg(target_os = "windows")]
    if needs_restore {
        windows_webview::restore(window, done);
    } else if let Some(done) = done {
        let _ = done.send(());
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, needs_restore);
        if let Some(done) = done {
            let _ = done.send(());
        }
    }
    flush_deferred_events(app, deferred);
}

pub(crate) fn schedule_initial_reveal_fallback(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(INITIAL_REVEAL_FALLBACK_DELAY).await;
        reveal_initial_main_window(&handle);
    });
}

fn reveal_initial_main_window(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if state.exit.load(Ordering::Acquire) != EXIT_RUNNING
        || !state.tray_suspend.claim_initial_reveal()
    {
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window("main") {
            let _ = window.show();
            let _ = window.set_focus();
        }
    });
}

#[tauri::command]
pub fn reveal_main_window(app: AppHandle) {
    reveal_initial_main_window(&app);
}

#[tauri::command]
pub fn set_tray_suspend_blocked(app: AppHandle, state: tauri::State<'_, AppState>, blocked: bool) {
    let (was_blocked, needs_restore, deferred) = state.tray_suspend.set_blocked(blocked);
    if blocked && (needs_restore || !deferred.is_empty()) {
        if let Some(window) = app.get_webview_window("main") {
            restore_webview_if_needed(&app, &window, needs_restore, deferred, None);
        }
        return;
    }
    if was_blocked && !blocked && state.exit.load(Ordering::Acquire) == EXIT_RUNNING {
        let hidden = app
            .get_webview_window("main")
            .and_then(|window| window.is_visible().ok())
            .is_some_and(|visible| !visible);
        if hidden {
            schedule_hidden_suspend(&app);
        }
    }
}

#[tauri::command]
pub fn take_message_activation(
    state: tauri::State<'_, AppState>,
) -> Result<Option<String>, IpcError> {
    let mut pending = state.pending_message_activation.lock().map_err(|_| {
        CoreError::Internal(
            i18n::pick("通知状态暂不可用", "Notification state is unavailable").into(),
        )
    })?;
    Ok(pending.take())
}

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

pub(crate) async fn prepare_quit(
    app: &AppHandle,
    preparation: &QuitPreparation,
    allow_prompt: bool,
    focus_window: bool,
) -> QuitReply {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(true);
    };
    #[derive(Clone, serde::Serialize)]
    struct Request {
        request_id: u64,
        allow_prompt: bool,
    }
    if focus_window {
        focus_and_wait_resume(app).await;
    }
    let (request_id, started, mut reply) =
        preparation.begin().map_err(|error| error.to_string())?;
    let outcome = match window.emit(
        PREPARE_QUIT,
        Request {
            request_id,
            allow_prompt,
        },
    ) {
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
    let count = 0u64;
    let text = tray_status_text(count);
    let open = MenuItem::with_id(app, "tray-open", tray_open_text(), true, None::<&str>)?;
    let status = MenuItem::with_id(app, "tray-unread", &text, false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "tray-quit", tray_quit_text(), true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &status, &separator, &quit])?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(base.clone())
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
    let init_handle = app.clone();
    let init_db = app.state::<AppState>().database.clone();
    tauri::async_runtime::spawn(async move {
        if let Ok(Ok(list)) =
            tauri::async_runtime::spawn_blocking(move || mailbox::folders(&init_db)).await
        {
            update_tray(&init_handle, list.inbox_unread);
        }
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
    if let Some(ref message_id) = message_id {
        let state = app.state::<AppState>();
        if let Ok(mut pending) = state.pending_message_activation.lock() {
            *pending = Some(message_id.clone());
        };
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        focus(&handle);
        if let Some(message_id) = message_id {
            let _ = handle.emit_to("main", EVENT_NAME, CoreEvent::OpenMessage { message_id });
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

fn show_existing_main_window(
    app: &AppHandle,
    window: &WebviewWindow,
    state: &AppState,
    done: Option<oneshot::Sender<()>>,
) {
    state.tray_suspend.claim_initial_reveal();
    let (needs_restore, deferred) = state.tray_suspend.resume();
    restore_webview_if_needed(app, window, needs_restore, deferred, done);
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
}

async fn focus_and_wait_resume(app: &AppHandle) {
    let state = app.state::<AppState>();
    if let Some(window) = app.get_webview_window("main") {
        let (done_tx, done_rx) = oneshot::channel();
        show_existing_main_window(app, &window, &state, Some(done_tx));
        let _ = tokio::time::timeout(Duration::from_secs(1), done_rx).await;
        return;
    }
    focus(app);
}

fn focus(app: &AppHandle) {
    let state = app.state::<AppState>();
    if let Some(window) = app.get_webview_window("main") {
        show_existing_main_window(app, &window, &state, None);
        return;
    }
    state.tray_suspend.cancel_hide();
    if state.exit.load(Ordering::Acquire) != EXIT_RUNNING {
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let state = handle.state::<AppState>();
        if let Some(window) = handle.get_webview_window("main") {
            show_existing_main_window(&handle, &window, &state, None);
            return;
        }
        state.tray_suspend.cancel_hide();
        if state.exit.load(Ordering::Acquire) != EXIT_RUNNING {
            return;
        }
        match crate::create_main_window(&handle) {
            Ok(window) => {
                state.tray_suspend.claim_initial_reveal();
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            Err(error) => {
                eprintln!("Could not recreate the main window: {error}");
            }
        }
    });
}

fn schedule_hidden_suspend(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.exit.load(Ordering::Acquire) != EXIT_RUNNING || state.tray_suspend.is_blocked() {
        return;
    }
    let generation = state.tray_suspend.begin_hide();
    #[cfg(target_os = "windows")]
    if let Some(window) = app.get_webview_window("main") {
        windows_webview::set_memory_low(&window, app.clone(), generation);
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(TRAY_IDLE_SUSPEND_DELAY).await;
        suspend_hidden_main_window(&handle, generation);
    });
}

fn suspend_hidden_main_window(app: &AppHandle, generation: u64) {
    let state = app.state::<AppState>();
    if state.exit.load(Ordering::Acquire) != EXIT_RUNNING
        || !state.tray_suspend.should_suspend(generation)
    {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let state = handle.state::<AppState>();
            if state.exit.load(Ordering::Acquire) != EXIT_RUNNING
                || !state.tray_suspend.should_suspend(generation)
            {
                return;
            }
            let Some(window) = handle.get_webview_window("main") else {
                return;
            };
            if window.is_visible().unwrap_or(true) {
                return;
            }
            windows_webview::suspend(&window, handle.clone(), generation);
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (app, generation);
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
            let started = tokio::time::Instant::now();
            let mut until = notification_coalesce_deadline(started, started);
            while let Ok(Some(more)) = tokio::time::timeout_at(until, queue.recv()).await {
                let remaining = MAX_NOTIFICATION_BATCH.saturating_sub(batch.len());
                if remaining > 0 {
                    let take = more.len().min(remaining);
                    overflow = overflow.saturating_add(more.len() - take);
                    batch.extend(more.into_iter().take(take));
                } else {
                    overflow = overflow.saturating_add(more.len());
                }
                until = notification_coalesce_deadline(tokio::time::Instant::now(), started);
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
            let active_accounts: HashSet<&str> = accounts
                .iter()
                .filter(|entry| entry.settings.enabled && !entry.settings.muted)
                .map(|entry| entry.id.as_str())
                .collect();
            batch.retain(|notice| active_accounts.contains(notice.account_id.as_str()));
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

fn notification_coalesce_deadline(
    now: tokio::time::Instant,
    started: tokio::time::Instant,
) -> tokio::time::Instant {
    (now + NOTIFICATION_QUIET_PERIOD).min(started + NOTIFICATION_MAX_DELAY)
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
    if let WindowEvent::Focused(true) = event {
        let state = window.state::<AppState>();
        if state.exit.load(Ordering::Acquire) == EXIT_RUNNING {
            let mail = state.mail.clone();
            tauri::async_runtime::spawn(async move {
                mail.wake(None).await;
            });
        }
        let (needs_restore, deferred) = state.tray_suspend.resume();
        if needs_restore || !deferred.is_empty() {
            if let Some(main_window) = window.app_handle().get_webview_window("main") {
                restore_webview_if_needed(
                    window.app_handle(),
                    &main_window,
                    needs_restore,
                    deferred,
                    None,
                );
            }
        }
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
        }
        (settings.close_to_tray, hint)
    } else {
        (false, false)
    };
    if hint {
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<AppState>();
            if let Ok(settings) = state.preferences.lock() {
                let _ = state.paths.save_preferences(&settings);
            };
        });
    }
    if hide {
        state.tray_suspend.claim_initial_reveal();
        let _ = window.hide();
        schedule_hidden_suspend(window.app_handle());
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
        if !state.update_exit.load(Ordering::Acquire) {
            focus(app);
        }
        return;
    }
    state.tray_suspend.cancel_hide();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = handle.state::<AppState>();
        match prepare_quit(&handle, &state.quit_preparation, true, true).await {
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
        shutdown_before_exit(&state).await;
        state.exit.store(EXIT_READY, Ordering::Release);
        handle.exit(0);
    });
}

async fn shutdown_before_exit(state: &AppState) {
    todo_reminders::stop(state).await;
    state.mail.shutdown().await;
    let _ = state.search.shutdown().await;
    let database = state.database.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || database.checkpoint()).await;
}

pub(crate) fn begin_update_exit(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    state.update_exit.store(true, Ordering::Release);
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
        state.update_exit.store(false, Ordering::Release);
        return Err(i18n::pick(
            "Pipit Mail 正在退出或更新，请稍后重试。",
            "Pipit Mail is already exiting or updating. Try again shortly.",
        )
        .into());
    }
    state.tray_suspend.cancel_hide();
    Ok(())
}

pub(crate) fn cancel_update_exit(app: &AppHandle, focus_if_manual: bool) {
    let state = app.state::<AppState>();
    state.update_exit.store(false, Ordering::Release);
    state.exit.store(EXIT_RUNNING, Ordering::Release);
    if focus_if_manual {
        focus(app);
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) async fn finish_update_exit(app: &AppHandle) {
    let state = app.state::<AppState>();
    shutdown_before_exit(&state).await;
    state.exit.store(EXIT_READY, Ordering::Release);
}

pub fn run_event(app: &AppHandle, event: RunEvent) {
    match event {
        RunEvent::ExitRequested { api, .. } => {
            if let Some(state) = app.try_state::<AppState>() {
                if state.exit.load(Ordering::Acquire) != EXIT_READY {
                    api.prevent_exit();
                    quit_app(app);
                }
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
    use super::{
        notification_coalesce_deadline, QuitPreparation, TraySuspendState, NOTIFICATION_MAX_DELAY,
        NOTIFICATION_QUIET_PERIOD,
    };
    use pipit_core::{config::UiLanguage, events::CoreEvent};
    use std::time::Duration;

    #[test]
    fn notification_coalescing_debounces_within_the_max_delay() {
        let started = tokio::time::Instant::from_std(std::time::Instant::now());
        assert_eq!(
            notification_coalesce_deadline(started, started),
            started + NOTIFICATION_QUIET_PERIOD
        );

        let later = started + Duration::from_secs(5);
        assert_eq!(
            notification_coalesce_deadline(later, started),
            later + NOTIFICATION_QUIET_PERIOD
        );

        let near_cap = started + NOTIFICATION_MAX_DELAY - Duration::from_millis(500);
        assert_eq!(
            notification_coalesce_deadline(near_cap, started),
            started + NOTIFICATION_MAX_DELAY
        );
        assert_eq!(
            notification_coalesce_deadline(started + NOTIFICATION_MAX_DELAY, started),
            started + NOTIFICATION_MAX_DELAY
        );
    }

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

    #[test]
    fn tray_suspend_cancels_stale_hide_respects_blockers_and_coalesces_events() {
        let suspend = TraySuspendState::default();
        assert!(suspend.claim_initial_reveal());
        assert!(!suspend.claim_initial_reveal());
        suspend.reset_initial_reveal();
        assert!(suspend.claim_initial_reveal());

        let first = suspend.begin_hide();
        assert!(suspend.should_suspend(first));
        suspend.mark_low_memory(true);
        let (needs_restore, deferred) = suspend.resume();
        assert!(needs_restore);
        assert!(deferred.is_empty());
        assert!(!suspend.should_suspend(first));

        let second = suspend.begin_hide();
        assert!(suspend.should_suspend(second));
        suspend.mark_low_memory(true);
        suspend.mark_webview_hidden(true);
        assert!(suspend.mark_suspended(second));

        // Events while suspended are coalesced and flushed on resume.
        assert!(suspend.defer_event_if_suspended(&CoreEvent::MailChanged {
            account_id: "a1".into()
        }));
        assert!(suspend.defer_event_if_suspended(&CoreEvent::MailChanged {
            account_id: "a2".into()
        }));
        assert!(suspend.defer_event_if_suspended(&CoreEvent::TodosChanged));
        assert!(suspend.defer_event_if_suspended(&CoreEvent::SyncStatus {
            account_id: "a1".into(),
            phase: "syncing".into(),
            message: None,
            language: UiLanguage::ZhCn,
        }));
        assert!(suspend.defer_event_if_suspended(&CoreEvent::SyncStatus {
            account_id: "a1".into(),
            phase: "idle".into(),
            message: None,
            language: UiLanguage::ZhCn,
        }));
        assert!(!suspend.defer_event_if_suspended(&CoreEvent::OpenMessage {
            message_id: "m1".into()
        }));

        let (was_blocked, needs_restore, deferred) = suspend.set_blocked(true);
        assert!(!was_blocked);
        assert!(needs_restore);
        assert!(!suspend.should_suspend(second));
        assert_eq!(deferred.len(), 3);
        assert!(deferred
            .iter()
            .any(|e| matches!(e, CoreEvent::MailChanged { .. })));
        assert!(deferred
            .iter()
            .any(|e| matches!(e, CoreEvent::TodosChanged)));
        assert!(deferred.iter().any(|e| matches!(
            e,
            CoreEvent::SyncStatus {
                account_id,
                phase,
                ..
            } if account_id == "a1" && phase == "idle"
        )));

        // Unblocking allows a fresh hide cycle; active events are not deferred.
        let (was_blocked, needs_restore, deferred) = suspend.set_blocked(false);
        assert!(was_blocked);
        assert!(!needs_restore);
        assert!(deferred.is_empty());
        assert!(!suspend.defer_event_if_suspended(&CoreEvent::TodosChanged));

        let third = suspend.begin_hide();
        suspend.mark_webview_hidden(true);
        assert!(suspend.defer_event_if_suspended(&CoreEvent::ContactsChanged));
        let flushed = suspend.clear_webview_hidden();
        assert_eq!(flushed.len(), 1);
        assert!(matches!(flushed[0], CoreEvent::ContactsChanged));
        assert!(suspend.should_suspend(third));
    }
}
