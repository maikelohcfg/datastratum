use datastratum_core::ExportFormat;
use std::path::PathBuf;
use tokio::sync::oneshot;

type Choice = Result<Option<PathBuf>, String>;
type Reply = oneshot::Sender<Choice>;
const UNAVAILABLE: &str = "The system Save As dialog could not be opened.";

pub fn filename(suggestion: Option<&str>, table: &str, format: ExportFormat) -> String {
    let supplied = suggestion
        .and_then(|name| {
            let (base, ext) = name.rsplit_once('.')?;
            (ExportFormat::ALL
                .iter()
                .any(|f| f.extension().eq_ignore_ascii_case(ext)))
            .then_some(base)
        })
        .unwrap_or(table);
    let clean: String = supplied
        .chars()
        .take(100)
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let base = clean.trim_matches([' ', '.']);
    format!(
        "{}.{}",
        if base.is_empty() { "export" } else { base },
        format.extension()
    )
}

pub async fn choose(window: tauri::WebviewWindow, name: String, format: ExportFormat) -> Choice {
    let parent = window.clone();
    let (reply, result) = oneshot::channel();
    window
        .run_on_main_thread(move || show(parent, name, format, reply))
        .map_err(|_| UNAVAILABLE)?;
    result.await.map_err(|_| UNAVAILABLE)?
}

#[cfg(target_os = "macos")]
fn show(parent: tauri::WebviewWindow, name: String, format: ExportFormat, reply: Reply) {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn ds_export_save(
            owner: *mut c_void,
            name: *const c_char,
            extension: *const c_char,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
    }
    unsafe extern "C" fn finish(ctx: *mut c_void, path: *const c_char) {
        let reply = unsafe { Box::from_raw(ctx.cast::<Reply>()) };
        let choice = (!path.is_null()).then(|| {
            PathBuf::from(std::ffi::OsStr::from_bytes(
                unsafe { CStr::from_ptr(path) }.to_bytes(),
            ))
        });
        let _ = reply.send(Ok(choice));
    }
    let (Ok(owner), Ok(name), Ok(ext)) = (
        parent.ns_window(),
        CString::new(name),
        CString::new(format.extension()),
    ) else {
        let _ = reply.send(Err(UNAVAILABLE.into()));
        return;
    };
    let ctx = Box::into_raw(Box::new(reply)).cast();
    if !unsafe { ds_export_save(owner, name.as_ptr(), ext.as_ptr(), ctx, finish) } {
        let _ = unsafe { Box::from_raw(ctx.cast::<Reply>()) }.send(Err(UNAVAILABLE.into()));
    }
}

#[cfg(target_os = "linux")]
fn show(parent: tauri::WebviewWindow, name: String, format: ExportFormat, reply: Reply) {
    use gtk::{FileChooserAction, FileChooserNative, FileFilter, ResponseType, prelude::*};
    let Ok(window) = parent.gtk_window() else {
        let _ = reply.send(Err(UNAVAILABLE.into()));
        return;
    };
    let dialog = FileChooserNative::new(
        Some("Export table"),
        Some(&window),
        FileChooserAction::Save,
        Some("Save"),
        Some("Cancel"),
    );
    dialog.set_do_overwrite_confirmation(true);
    dialog.set_local_only(true);
    dialog.set_current_name(&name);
    let filter = FileFilter::new();
    filter.set_name(Some(&format.extension().to_uppercase()));
    filter.add_pattern(&format!("*.{}", format.extension()));
    dialog.add_filter(filter);
    // The GTK nested event loop continues to dispatch events on the main thread.
    let choice = if dialog.run() == ResponseType::Accept {
        dialog
            .filename()
            .map(Some)
            .ok_or_else(|| UNAVAILABLE.to_string())
    } else {
        Ok(None)
    };
    let _ = reply.send(choice);
}

#[cfg(windows)]
fn show(parent: tauri::WebviewWindow, name: String, format: ExportFormat, reply: Reply) {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let Ok(window) = parent.hwnd() else {
        let _ = reply.send(Err(UNAVAILABLE.into()));
        return;
    };
    let ext = format.extension();
    let filter = format!("{}\0*.{}\0\0", ext.to_uppercase(), ext)
        .encode_utf16()
        .collect::<Vec<_>>();
    let suffix = ext.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let mut buffer = vec![0u16; 32768];
    for (slot, c) in buffer.iter_mut().zip(name.encode_utf16()) {
        *slot = c;
    }
    let mut params = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: window.0,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrDefExt: suffix.as_ptr(),
        Flags: OFN_EXPLORER
            | OFN_OVERWRITEPROMPT
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_NOTESTFILECREATE,
        ..Default::default()
    };
    let choice = if unsafe { GetSaveFileNameW(&mut params) } != 0 {
        let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        Ok(Some(PathBuf::from(OsString::from_wide(&buffer[..len]))))
    } else if unsafe { CommDlgExtendedError() } == 0 {
        Ok(None)
    } else {
        Err(UNAVAILABLE.into())
    };
    let _ = reply.send(choice);
}
