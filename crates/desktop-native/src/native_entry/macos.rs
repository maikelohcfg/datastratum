use super::*;
use std::ffi::{CString, c_char, c_void};

unsafe extern "C" {
    fn ds_credential_sheet(
        owner: *mut c_void,
        target: *const c_char,
        saved: bool,
        replacing: bool,
        available: bool,
        session: bool,
        context: *mut c_void,
        finish: unsafe extern "C" fn(*mut c_void, i32, *const u8, usize),
        recheck: extern "C" fn() -> bool,
    ) -> bool;
    fn ds_provider_key_sheet(
        owner: *mut c_void,
        target: *const c_char,
        replacing: bool,
        available: bool,
        context: *mut c_void,
        finish: unsafe extern "C" fn(*mut c_void, i32, *const u8, usize),
        recheck: extern "C" fn() -> bool,
    ) -> bool;
}

extern "C" fn recheck() -> bool {
    storage_available()
}

// AppKit completes exactly once. The borrowed UTF-8 buffer is wiped by the
// sheet after this callback; only the zeroizing Rust owner survives it.
unsafe extern "C" fn finish(context: *mut c_void, destination: i32, bytes: *const u8, len: usize) {
    let reply = unsafe { Box::from_raw(context.cast::<Reply>()) };
    let value = match destination {
        0 => Ok(None),
        1 | 2 if !bytes.is_null() && len > 0 => {
            let bytes = unsafe { std::slice::from_raw_parts(bytes, len) };
            Ok(Some(EntryChoice {
                secret: SecretValue::new(bytes.to_vec()),
                storage: if destination == 1 {
                    ProfileStorage::Native
                } else {
                    ProfileStorage::Session
                },
            }))
        }
        _ => Err(OPEN_ERROR.into()),
    };
    let _ = reply.send(value);
}

pub(super) fn show(window: &tauri::WebviewWindow, prompt: Prompt, reply: Reply) {
    let (Ok(owner), Ok(target)) = (window.ns_window(), CString::new(prompt.target)) else {
        let _ = reply.send(Err(OPEN_ERROR.into()));
        return;
    };
    let context = Box::into_raw(Box::new(reply)).cast();
    let presented = if prompt.api_key {
        unsafe {
            ds_provider_key_sheet(
                owner,
                target.as_ptr(),
                prompt.context.replacing,
                prompt.context.native_available,
                context,
                finish,
                recheck,
            )
        }
    } else {
        unsafe {
            ds_credential_sheet(
                owner,
                target.as_ptr(),
                prompt.context.saved,
                prompt.context.replacing,
                prompt.context.native_available,
                prompt.initial_session,
                context,
                finish,
                recheck,
            )
        }
    };
    if !presented {
        unsafe { finish(context, -1, std::ptr::null(), 0) }
    }
}
