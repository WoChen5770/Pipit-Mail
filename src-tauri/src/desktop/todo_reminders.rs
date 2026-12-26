use crate::{todo_commands::now, AppState};
use pipit_core::{
    events::CoreEvent,
    i18n,
    todos::{self, ClaimedReminder, DeliveryFailure, ReminderClaim},
};
use std::{
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use tauri_plugin_notification::NotificationExt;
use tokio::sync::Notify;

const CHECK_INTERVAL: Duration = Duration::from_secs(30);
const ERROR_RETRY_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct TodoWake {
    pub(crate) changed: Notify,
    resumed_at: AtomicI64,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl TodoWake {
    fn resumed(&self) {
        self.resumed_at.store(now() + 1, Ordering::Release);
        self.changed.notify_one();
    }
}

pub(crate) fn start(app: &AppHandle) {
    watch_resume(app.state::<AppState>().todos.wake.clone());
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = handle.state::<AppState>();
        // Entries already due when this process starts were missed while it was stopped.
        let mut catch_up_before = now() + 1;
        while !state.todos.stopping.load(Ordering::Acquire) {
            let wall = now();
            catch_up_before =
                catch_up_before.max(state.todos.wake.resumed_at.load(Ordering::Acquire));
            let wait = match todos::next_reminder(&state.database) {
                Ok(Some(next)) if next <= wall => {
                    if let Err(error) = dispatch_due(&handle, &state, catch_up_before).await {
                        eprintln!("Could not process todo reminder: {error}");
                        Some(ERROR_RETRY_INTERVAL)
                    } else {
                        continue;
                    }
                }
                Ok(Some(next)) => {
                    Some(Duration::from_secs((next - wall) as u64).min(CHECK_INTERVAL))
                }
                Ok(None) => None,
                Err(error) => {
                    eprintln!("Could not read todo reminders: {error}");
                    Some(ERROR_RETRY_INTERVAL)
                }
            };
            let monotonic = Instant::now();
            match wait {
                Some(delay) => {
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {},
                        _ = state.todos.wake.changed.notified() => {},
                    }
                    let after = now();
                    // On some systems the monotonic clock excludes sleep. On others, the
                    // interval itself overruns during sleep. Check for either kind of gap.
                    if after - wall > delay.as_secs() as i64 + 1
                        || after - wall > monotonic.elapsed().as_secs() as i64 + 1
                    {
                        catch_up_before = after;
                    }
                }
                None => {
                    state.todos.wake.changed.notified().await;
                }
            }
        }
    });
}

pub(super) async fn stop(state: &AppState) {
    let _submission = state.todos.submission.lock().await;
    state.todos.stopping.store(true, Ordering::Release);
    state.todos.wake.changed.notify_one();
}

async fn dispatch_due(
    app: &AppHandle,
    state: &AppState,
    catch_up_before: i64,
) -> pipit_core::Result<()> {
    let mut authorization = None;
    loop {
        let submission = state.todos.submission.lock().await;
        if state.todos.stopping.load(Ordering::Acquire) {
            return Ok(());
        }
        match todos::claim_due(
            &state.database,
            now(),
            catch_up_before,
            authorization.is_some(),
        )? {
            ReminderClaim::Idle => return Ok(()),
            ReminderClaim::NeedsAuthorization => {
                // The platform can ask the user for permission. Keep editing available
                // during the prompt and claim against the current schedule afterward.
                drop(submission);
                authorization = Some(authorize(app).await);
                continue;
            }
            ReminderClaim::Missed => {}
            ReminderClaim::Ready(reminder) => {
                let delivery = match authorization.unwrap_or(Ok(())) {
                    Ok(()) => deliver(app, &reminder).await,
                    Err(failure) => Err(failure),
                };
                if let Err(failure) = delivery {
                    todos::record_delivery_failure(&state.database, &reminder, failure)?;
                }
            }
        }
        drop(submission);
        super::emit_core_event(app, CoreEvent::TodosChanged);
    }
}

async fn authorize(_app: &AppHandle) -> Result<(), DeliveryFailure> {
    #[cfg(target_os = "macos")]
    {
        use super::macos_notifications as native;
        return native::authorize(_app)
            .await
            .map(|_| ())
            .map_err(mac_failure);
    }
    #[cfg(not(target_os = "macos"))]
    Ok(())
}

#[cfg(target_os = "macos")]
fn mac_failure(error: String) -> DeliveryFailure {
    if super::macos_notifications::is_permission_disabled(&error) {
        DeliveryFailure::Denied
    } else {
        eprintln!("macOS todo reminder failed: {error}");
        DeliveryFailure::Failed
    }
}

async fn deliver(app: &AppHandle, reminder: &ClaimedReminder) -> Result<(), DeliveryFailure> {
    let title = i18n::pick("Pipit Mail · 待办提醒", "Pipit Mail · Todo Reminder");
    let body: String = reminder
        .title
        .chars()
        .filter(|c| !c.is_control())
        .take(150)
        .collect();
    #[cfg(target_os = "macos")]
    {
        use super::macos_notifications as native;
        native::submit(
            app,
            format!("{}{}", native::TODO_PREFIX, reminder.todo_id),
            title.into(),
            body,
        )
        .await
        .map_err(mac_failure)
    }
    #[cfg(target_os = "windows")]
    {
        super::windows_todo_notifications::send(app, title, &body, &reminder.todo_id)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        app.notification()
            .builder()
            .title(title)
            .body(body)
            .extra("todo_id", &reminder.todo_id)
            .show()
            .map_err(|_| DeliveryFailure::Failed)
    }
}

#[cfg(target_os = "macos")]
fn watch_resume(wake: Arc<TodoWake>) {
    use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
    use objc2_foundation::NSNotification;
    let did_wake = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| wake.resumed());
    // SAFETY: NotificationCenter copies the block, which captures only thread-safe state.
    // The workspace center retains the process-lifetime observer.
    unsafe {
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidWakeNotification),
                None,
                None,
                &did_wake,
            );
    }
}

#[cfg(target_os = "windows")]
fn watch_resume(wake: Arc<TodoWake>) {
    use std::{ffi::c_void, ptr::null_mut, sync::OnceLock};
    use windows::Win32::{
        Foundation::{ERROR_SUCCESS, HANDLE},
        System::Power::{
            PowerRegisterSuspendResumeNotification, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
        },
        UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC},
    };
    static WAKE: OnceLock<Arc<TodoWake>> = OnceLock::new();
    unsafe extern "system" fn resume(_: *const c_void, event: u32, _: *const c_void) -> u32 {
        if event == PBT_APMRESUMEAUTOMATIC {
            if let Some(wake) = WAKE.get() {
                wake.resumed();
            }
        }
        ERROR_SUCCESS.0
    }
    if WAKE.set(wake).is_err() {
        return;
    }
    let mut callback = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(resume),
        Context: null_mut(),
    };
    let mut registration = null_mut();
    // SAFETY: Registration reads the callback record synchronously. The callback
    // and its shared state live for the process lifetime.
    let status = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            HANDLE((&mut callback as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast()),
            &mut registration,
        )
    };
    if status != ERROR_SUCCESS {
        eprintln!(
            "Could not register for Windows wake notifications: {}",
            status.0
        );
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn watch_resume(_: Arc<TodoWake>) {}
