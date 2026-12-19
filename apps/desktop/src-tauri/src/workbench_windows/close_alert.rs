//! A native close question for a window whose page did not answer. The page
//! may be frozen or may have crashed, so this never depends on the renderer.
//! Any failure to show the question keeps the window open.
//! The exit's own question uses it with no window: it is then app-modal.
use tauri::{AppHandle, Runtime, WebviewWindow};

pub(super) struct Alert {
    pub title: &'static str,
    pub body: String,
    pub discard: &'static str,
    /// The answer that keeps the window open. Windows shows Yes and No, and explains
    /// both in the text.
    pub keep: &'static str,
}

pub(super) type Done = Box<dyn FnOnce(bool) + Send>;

/// Calls `done(true)` only when the person chose to discard.
pub(super) fn ask<R: Runtime>(window: WebviewWindow<R>, alert: Alert, done: Done) {
    let (done, fallback) = once(done);
    let parent = window.clone();
    if window
        .run_on_main_thread(move || show(Some(parent), alert, done))
        .is_err()
    {
        fallback();
    }
}

/// Ask with no parent window, app-modal. Returns an error, without calling `done`, when
/// the main thread no longer takes tasks: the event loop has ended.
#[cfg_attr(test, allow(dead_code))]
pub(super) fn ask_app<R: Runtime>(app: &AppHandle<R>, alert: Alert, done: Done) -> Result<(), ()> {
    app.run_on_main_thread(move || show::<R>(None, alert, done))
        .map_err(|_| ())
}

// Keep the callback reachable if the main thread refuses the task.
fn once(done: Done) -> (Done, impl FnOnce()) {
    use std::sync::{Arc, Mutex};
    let slot = Arc::new(Mutex::new(Some(done)));
    let shown = slot.clone();
    (
        Box::new(move |discard| {
            if let Some(done) = shown.lock().expect("close alert").take() {
                done(discard);
            }
        }),
        move || {
            if let Some(done) = slot.lock().expect("close alert").take() {
                done(false);
            }
        },
    )
}

#[cfg(target_os = "macos")]
fn show<R: Runtime>(parent: Option<WebviewWindow<R>>, alert: Alert, done: Done) {
    use std::ffi::{CString, c_char, c_void};
    unsafe extern "C" {
        fn ds_close_alert(
            owner: *mut c_void,
            title: *const c_char,
            body: *const c_char,
            discard: *const c_char,
            keep: *const c_char,
            ctx: *mut c_void,
            finish: unsafe extern "C" fn(*mut c_void, bool),
        );
    }
    unsafe extern "C" fn finish(ctx: *mut c_void, discard: bool) {
        let done = unsafe { Box::from_raw(ctx.cast::<Done>()) };
        done(discard);
    }
    let text = |value: &str| CString::new(value.replace('\0', "")).expect("NUL removed");
    let (title, body, discard, keep) = (
        text(alert.title),
        text(&alert.body),
        text(alert.discard),
        text(alert.keep),
    );
    let owner = parent
        .and_then(|parent| parent.ns_window().ok())
        .unwrap_or(std::ptr::null_mut());
    let ctx = Box::into_raw(Box::new(done)).cast();
    unsafe {
        ds_close_alert(
            owner,
            title.as_ptr(),
            body.as_ptr(),
            discard.as_ptr(),
            keep.as_ptr(),
            ctx,
            finish,
        )
    };
}

#[cfg(target_os = "linux")]
fn show<R: Runtime>(parent: Option<WebviewWindow<R>>, alert: Alert, done: Done) {
    use gtk::{ButtonsType, DialogFlags, MessageDialog, MessageType, ResponseType, prelude::*};
    let window = parent.and_then(|parent| parent.gtk_window().ok());
    let dialog = MessageDialog::new(
        window.as_ref(),
        DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
        MessageType::Warning,
        ButtonsType::None,
        alert.title,
    );
    dialog.set_secondary_text(Some(alert.body.as_str()));
    dialog.add_button(alert.discard, ResponseType::Accept);
    dialog.add_button(alert.keep, ResponseType::Cancel);
    dialog.set_default_response(ResponseType::Cancel);
    // The GTK nested event loop continues to dispatch events on the main thread.
    let discard = dialog.run() == ResponseType::Accept;
    dialog.close();
    done(discard);
}

#[cfg(windows)]
fn show<R: Runtime>(parent: Option<WebviewWindow<R>>, alert: Alert, done: Done) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let wide = |value: &str| {
        value
            .encode_utf16()
            .filter(|unit| *unit != 0)
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    // MessageBox has no custom labels. Name the effect of each answer and
    // make No, which keeps the work, the default.
    let text = wide(&format!(
        "{}\n\nChoose Yes to {}. Choose No to {}.",
        alert.body,
        alert.discard.to_lowercase(),
        alert.keep.to_lowercase()
    ));
    let title = wide(alert.title);
    let owner = parent
        .and_then(|parent| parent.hwnd().ok())
        .map(|window| window.0)
        .unwrap_or(std::ptr::null_mut());
    // With no window, the question is modal for the app's thread and comes to the front.
    let alone = if owner.is_null() {
        MB_TASKMODAL | MB_SETFOREGROUND
    } else {
        0
    };
    let answer = unsafe {
        MessageBoxW(
            owner,
            text.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | alone,
        )
    };
    done(answer == IDYES);
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn show<R: Runtime>(_: Option<WebviewWindow<R>>, _: Alert, done: Done) {
    done(false);
}
