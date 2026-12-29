use block2::RcBlock;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSEvent, NSEventMask, NSEventPhase};
use std::{
    cell::RefCell,
    ptr::NonNull,
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
};
use tauri::{AppHandle, Manager};

const MODE_UNKNOWN: u8 = 0;
const MODE_DISCRETE: u8 = 1;
const MODE_PRECISE: u8 = 2;

static INSTALLED: AtomicBool = AtomicBool::new(false);
static LAST_MODE: AtomicU8 = AtomicU8::new(MODE_UNKNOWN);
static SYNCED_MODE: AtomicU8 = AtomicU8::new(MODE_UNKNOWN);

thread_local! {
    static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

fn mode_script(mode: u8) -> Option<&'static str> {
    match mode {
        MODE_DISCRETE => Some("window.__PIPIT_WHEEL_MODE__ = 'discrete';"),
        MODE_PRECISE => Some("window.__PIPIT_WHEEL_MODE__ = 'precise';"),
        _ => None,
    }
}

pub(crate) fn init_script() -> Option<&'static str> {
    mode_script(LAST_MODE.load(Ordering::Acquire))
}

pub(crate) fn reset_window_sync() {
    SYNCED_MODE.store(MODE_UNKNOWN, Ordering::Release);
}

pub(crate) fn install(app: &AppHandle) {
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    let handle = app.clone();
    if app
        .run_on_main_thread(move || {
            let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit invokes the local monitor on the main thread with a live
                // NSEvent and expects the same pointer back to pass the event through.
                let ns_event = unsafe { event.as_ref() };
                let precise = ns_event.hasPreciseScrollingDeltas()
                    || ns_event.phase() != NSEventPhase::None
                    || ns_event.momentumPhase() != NSEventPhase::None;
                let mode = if precise { MODE_PRECISE } else { MODE_DISCRETE };
                LAST_MODE.store(mode, Ordering::Release);
                if SYNCED_MODE.swap(mode, Ordering::AcqRel) != mode {
                    if let (Some(window), Some(script)) =
                        (handle.get_webview_window("main"), mode_script(mode))
                    {
                        if window.eval(script).is_err() {
                            SYNCED_MODE.store(MODE_UNKNOWN, Ordering::Release);
                        }
                    } else {
                        SYNCED_MODE.store(MODE_UNKNOWN, Ordering::Release);
                    }
                }
                event.as_ptr()
            });
            // SAFETY: Registered on the main thread and retained for the app lifetime.
            let monitor = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::ScrollWheel,
                    &block,
                )
            };
            if let Some(monitor) = monitor {
                MONITOR.with(|slot| slot.replace(Some(monitor)));
            } else {
                INSTALLED.store(false, Ordering::Release);
            }
        })
        .is_err()
    {
        INSTALLED.store(false, Ordering::Release);
    }
}
