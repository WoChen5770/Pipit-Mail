use block2::{DynBlock, RcBlock};
use objc2::{
    define_class, msg_send,
    rc::Retained,
    runtime::{Bool, ProtocolObject},
    AnyThread, DefinedClass,
};
use objc2_foundation::{NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAlertStyle, UNAuthorizationOptions, UNAuthorizationStatus, UNErrorCode, UNErrorDomain,
    UNMutableNotificationContent, UNNotification, UNNotificationDefaultActionIdentifier,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSetting, UNNotificationSettings, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use pipit_core::i18n;
use std::{cell::RefCell, ptr::NonNull, time::Duration};
use tauri::{AppHandle, Manager};
use tokio::sync::{mpsc, Mutex};

pub(super) const MAIL_PREFIX: &str = "pipit:mail:";
pub(super) const TODO_PREFIX: &str = "pipit:todo:";
pub(super) const TEST_ID: &str = "pipit:test";
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);
const PERMISSION_TIMEOUT: Duration = Duration::from_secs(60);
const PERMISSION_DISABLED_ZH: &str = "请在 macOS 系统设置的「通知」里允许 Pipit Mail 发送通知。";
const PERMISSION_DISABLED_EN: &str =
    "Allow Pipit Mail to send notifications in macOS System Settings.";

pub(super) fn is_permission_disabled(error: &str) -> bool {
    matches!(error, PERMISSION_DISABLED_ZH | PERMISSION_DISABLED_EN)
}

fn permission_disabled() -> String {
    i18n::pick(PERMISSION_DISABLED_ZH, PERMISSION_DISABLED_EN).into()
}

fn error_message(error: &NSError) -> String {
    // SAFETY: UserNotifications is loaded before invoking any of its callbacks.
    let domain = unsafe { UNErrorDomain };
    if error.code() == UNErrorCode::NotificationsNotAllowed.0
        && domain.is_some_and(|domain| domain == &*error.domain())
    {
        return permission_disabled();
    }
    error.localizedDescription().to_string()
}

struct NativeNotifications {
    authorization: Mutex<()>,
}

thread_local! {
    // Notification Center keeps a weak reference to its delegate.
    static DELEGATE: RefCell<Option<Retained<NotificationDelegate>>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and AppHandle is thread-safe.
    #[unsafe(super = NSObject)]
    #[thread_kind = AnyThread]
    #[ivars = AppHandle]
    struct NotificationDelegate;

    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion.call((presentation_options(),));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_respond(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &DynBlock<dyn Fn()>,
        ) {
            if &*response.actionIdentifier() == unsafe { UNNotificationDefaultActionIdentifier } {
                let identifier = response.notification().request().identifier().to_string();
                if let Some(todo_id) = identifier.strip_prefix(TODO_PREFIX) {
                    super::open_todo_from_notification(self.ivars(), todo_id.to_owned());
                } else {
                    let message_id = identifier.strip_prefix(MAIL_PREFIX).map(str::to_owned);
                    super::open_from_notification(self.ivars(), message_id);
                }
            }
            completion.call(());
        }
    }
);

#[allow(deprecated)]
fn presentation_options() -> UNNotificationPresentationOptions {
    if objc2::available!(macos = 11.0) {
        UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List
    } else {
        UNNotificationPresentationOptions::Alert
    }
}

pub(super) fn install(app: &AppHandle) -> bool {
    if !objc2::available!(macos = 10.14) {
        return false;
    }
    let bundle = NSBundle::mainBundle();
    if bundle.bundleIdentifier().is_none() || !bundle.bundlePath().to_string().ends_with(".app") {
        return false;
    }
    let delegate = NotificationDelegate::alloc().set_ivars(app.clone());
    let delegate: Retained<NotificationDelegate> = unsafe { msg_send![super(delegate), init] };
    UNUserNotificationCenter::currentNotificationCenter()
        .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    DELEGATE.with(|current| current.replace(Some(delegate)));
    app.manage(NativeNotifications {
        authorization: Mutex::new(()),
    });
    true
}

pub(super) fn active(app: &AppHandle) -> bool {
    app.try_state::<NativeNotifications>().is_some()
}

async fn with_center<T: Send + 'static>(
    app: &AppHandle,
    timeout: Duration,
    action: impl FnOnce(&UNUserNotificationCenter, mpsc::Sender<T>) + Send + 'static,
) -> Result<T, String> {
    let (tx, mut rx) = mpsc::channel(1);
    app.run_on_main_thread(move || {
        action(&UNUserNotificationCenter::currentNotificationCenter(), tx);
    })
    .map_err(|error| error.to_string())?;
    tokio::time::timeout(timeout, rx.recv())
        .await
        .map_err(|_| {
            i18n::pick(
                "等待 macOS 通知服务响应超时。",
                "The macOS notification service did not respond in time.",
            )
            .to_owned()
        })?
        .ok_or_else(|| {
            i18n::pick(
                "macOS 通知服务未返回结果。",
                "The macOS notification service did not return a result.",
            )
            .to_owned()
        })
}

async fn settings(app: &AppHandle) -> Result<(UNAuthorizationStatus, bool), String> {
    with_center(app, RESPONSE_TIMEOUT, |center, tx| {
        let callback = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: The settings belong to this callback and are read synchronously.
            let settings = unsafe { settings.as_ref() };
            let banners = settings.alertSetting() == UNNotificationSetting::Enabled
                && settings.alertStyle() != UNAlertStyle::None;
            let _ = tx.try_send((settings.authorizationStatus(), banners));
        });
        center.getNotificationSettingsWithCompletionHandler(&callback);
    })
    .await
}

pub(super) async fn send(
    app: &AppHandle,
    identifier: String,
    title: String,
    body: String,
) -> Result<bool, String> {
    let banners = authorize(app).await?;
    submit(app, identifier, title, body).await?;
    Ok(banners)
}

pub(super) async fn authorize(app: &AppHandle) -> Result<bool, String> {
    let state = app.try_state::<NativeNotifications>().ok_or_else(|| {
        i18n::pick(
            "请从已打包的 macOS 版 Pipit Mail 测试系统通知。",
            "Test system notifications from the packaged macOS app.",
        )
    })?;
    let (mut authorization, mut banners) = settings(app).await?;
    if authorization == UNAuthorizationStatus::NotDetermined {
        let _request = state.authorization.lock().await;
        (authorization, banners) = settings(app).await?;
        if authorization == UNAuthorizationStatus::NotDetermined {
            let granted = with_center(app, PERMISSION_TIMEOUT, |center, tx| {
                let callback = RcBlock::new(move |granted: Bool, error: *mut NSError| {
                    // SAFETY: A non-null NSError is available throughout the callback.
                    let result = unsafe { error.as_ref() }
                        .map(|error| Err(error_message(error)))
                        .unwrap_or_else(|| Ok(granted.as_bool()));
                    let _ = tx.try_send(result);
                });
                center.requestAuthorizationWithOptions_completionHandler(
                    UNAuthorizationOptions::Alert,
                    &callback,
                );
            })
            .await??;
            if !granted {
                return Err(permission_disabled());
            }
            (authorization, banners) = settings(app).await?;
        }
    }
    if !matches!(
        authorization,
        UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Provisional
    ) {
        return Err(permission_disabled());
    }

    Ok(banners)
}

pub(super) async fn submit(
    app: &AppHandle,
    identifier: String,
    title: String,
    body: String,
) -> Result<(), String> {
    with_center(app, RESPONSE_TIMEOUT, move |center, tx| {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&title));
        content.setBody(&NSString::from_str(&body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&identifier),
            &content,
            None,
        );
        let callback = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: A non-null NSError is available throughout the callback.
            let result = unsafe { error.as_ref() }
                .map(|error| Err(error_message(error)))
                .unwrap_or(Ok(()));
            let _ = tx.try_send(result);
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&callback));
    })
    .await?
}
