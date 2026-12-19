use objc2_app_kit::{NSWindow, NSWindowButton};
use tauri::{WebviewWindow, WindowEvent};

pub(crate) fn attach(window: &WebviewWindow) -> Result<(), Box<dyn std::error::Error>> {
    apply(window)?;
    let reapply_window = window.clone();
    window.on_window_event(move |event| {
        if matches!(
            event,
            WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
                | WindowEvent::Focused(_)
        ) {
            let target = reapply_window.clone();
            let _ = reapply_window.run_on_main_thread(move || {
                let _ = apply(&target);
            });
        }
    });
    Ok(())
}

fn apply(window: &WebviewWindow) -> Result<(), Box<dyn std::error::Error>> {
    if objc2::MainThreadMarker::new().is_none() {
        return Err("macOS window buttons can only be hidden on the main thread".into());
    }
    let raw_window = window.ns_window()?;
    // SAFETY: `raw_window` is the live NSWindow owned by the Tauri window, and the
    // main-thread check above guarantees that AppKit is accessed on its UI thread.
    let ns_window = unsafe { &*raw_window.cast::<NSWindow>() };
    hide_standard_buttons(ns_window);
    Ok(())
}

fn hide_standard_buttons(window: &NSWindow) {
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(button) = window.standardWindowButton(kind) {
            button.setHidden(true);
        }
    }
}
