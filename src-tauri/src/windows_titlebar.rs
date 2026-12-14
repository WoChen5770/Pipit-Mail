use std::{cell::Cell, ffi::c_void, sync::OnceLock};

use serde::Serialize;
use tauri::{Emitter, WebviewWindow, WindowEvent};
use windows::{
    core::w,
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT,
                TRACKMOUSEEVENT,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, GetClientRect, GetCursorPos, GetParent,
                GetWindowLongPtrW, GetWindowRect, IsZoomed, PostMessageW, RegisterClassW,
                SetWindowLongPtrW, SetWindowPos, GWLP_USERDATA, HTMAXBUTTON, HWND_TOP, SC_MAXIMIZE,
                SC_RESTORE, SM_CYFRAME, SWP_NOACTIVATE, WM_CAPTURECHANGED, WM_ERASEBKGND,
                WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN,
                WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_SYSCOMMAND, WNDCLASSW, WS_CHILD,
                WS_EX_NOPARENTNOTIFY, WS_VISIBLE,
            },
        },
    },
};

// These dimensions follow the Windows title bar in styles.css.
const BUTTON_WIDTH: i32 = 46;
const TITLEBAR_HEIGHT: i32 = 32;

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Appearance {
    Idle,
    Hovered,
    Pressed,
}

struct SnapButton {
    window: WebviewWindow,
    appearance: Cell<Appearance>,
}

static SNAP_BUTTON_CLASS: OnceLock<()> = OnceLock::new();

pub fn attach(window: &WebviewWindow) -> Result<(), Box<dyn std::error::Error>> {
    let parent = window.hwnd()?;
    let class_name = w!("PipitMailSnapButton");
    // SAFETY: Attach runs on the parent window's UI thread. The class and callback
    // live for the process, and the parent owns the lifetime of the child window.
    let child = unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        if SNAP_BUTTON_CLASS.get().is_none() {
            const ERROR_CLASS_ALREADY_EXISTS: i32 = 1410;
            if RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpszClassName: class_name,
                lpfnWndProc: Some(button_proc),
                ..Default::default()
            }) == 0
            {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS) {
                    return Err(error.into());
                }
            }
            let _ = SNAP_BUTTON_CLASS.set(());
        }
        let child = CreateWindowExW(
            WS_EX_NOPARENTNOTIFY,
            class_name,
            w!(""),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            0,
            0,
            Some(parent),
            None,
            Some(instance),
            None,
        )?;
        let state = Box::new(SnapButton {
            window: window.clone(),
            appearance: Cell::new(Appearance::Idle),
        });
        SetWindowLongPtrW(child, GWLP_USERDATA, Box::into_raw(state) as isize);
        child
    };
    position_button(parent, child);

    let child_handle = child.0 as usize;
    let parent_handle = parent.0 as usize;
    window.on_window_event(move |event| {
        if matches!(
            event,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }
        ) {
            position_button(
                HWND(parent_handle as *mut c_void),
                HWND(child_handle as *mut c_void),
            );
        }
    });
    Ok(())
}

fn position_button(parent: HWND, child: HWND) {
    // SAFETY: The handles belong to the same UI thread and follow the main window lifetime.
    unsafe {
        let mut client = RECT::default();
        let dpi = GetDpiForWindow(parent);
        if dpi == 0 || GetClientRect(parent, &mut client).is_err() {
            return;
        }
        let scale = |pixels| (pixels * dpi as i32 + 48) / 96;
        let top = if IsZoomed(parent).as_bool() {
            0
        } else {
            GetSystemMetricsForDpi(SM_CYFRAME, dpi) + 1
        };
        let left = client.right - scale(2 * BUTTON_WIDTH);
        let right = client.right - scale(BUTTON_WIDTH);
        let _ = SetWindowPos(
            child,
            Some(HWND_TOP),
            left,
            top,
            right - left,
            scale(TITLEBAR_HEIGHT) - top,
            SWP_NOACTIVATE,
        );
    }
}

fn set_appearance(hwnd: HWND, next: Appearance) -> bool {
    // SAFETY: Only button_proc calls this, before the child releases its state.
    let state = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SnapButton).as_ref() };
    if let Some(state) = state {
        if state.appearance.replace(next) != next {
            let window = state.window.clone();
            let _ = window.emit_to(window.label(), "windows-snap-button", next);
            return true;
        }
    }
    false
}

fn cursor_over_button(hwnd: HWND) -> bool {
    let mut rect = RECT::default();
    let mut point = POINT::default();
    // SAFETY: Both output pointers are valid for the calls.
    (unsafe { GetWindowRect(hwnd, &mut rect).is_ok() && GetCursorPos(&mut point).is_ok() })
        && (rect.left..rect.right).contains(&point.x)
        && (rect.top..rect.bottom).contains(&point.y)
}

unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Windows calls this procedure on the child's UI thread with live handles.
    unsafe {
        match msg {
            // The non-painting child owns hit testing over the HTML maximize button.
            WM_NCHITTEST => return LRESULT(HTMAXBUTTON as isize),
            WM_ERASEBKGND => return LRESULT(1),
            WM_NCMOUSEMOVE => {
                if set_appearance(hwnd, Appearance::Hovered) {
                    let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    });
                }
            }
            WM_NCMOUSELEAVE | WM_CAPTURECHANGED => {
                set_appearance(hwnd, Appearance::Idle);
            }
            WM_NCLBUTTONDOWN => {
                SetCapture(hwnd);
                set_appearance(hwnd, Appearance::Pressed);
                return LRESULT(0);
            }
            WM_MOUSEMOVE if GetCapture() == hwnd => {
                set_appearance(
                    hwnd,
                    if cursor_over_button(hwnd) {
                        Appearance::Pressed
                    } else {
                        Appearance::Idle
                    },
                );
                return LRESULT(0);
            }
            WM_LBUTTONUP if GetCapture() == hwnd => {
                let clicked = cursor_over_button(hwnd);
                let _ = ReleaseCapture();
                if clicked {
                    if let Ok(parent) = GetParent(hwnd) {
                        let action = if IsZoomed(parent).as_bool() {
                            SC_RESTORE
                        } else {
                            SC_MAXIMIZE
                        };
                        let _ = PostMessageW(
                            Some(parent),
                            WM_SYSCOMMAND,
                            WPARAM(action as usize),
                            LPARAM(0),
                        );
                    }
                }
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                let state = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut SnapButton;
                if !state.is_null() {
                    drop(Box::from_raw(state));
                }
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
