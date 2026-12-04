use datastratum_core::{DuckdbSourceKind, ExportFormat, SqliteFileIntent};
use std::path::PathBuf;
use tokio::sync::oneshot;

type Choice = Result<Option<PathBuf>, String>;
type Reply = oneshot::Sender<Choice>;
const UNAVAILABLE: &str = "The system file dialog could not be opened.";

enum Purpose {
    Export(String, String, ExportKind),
    Plugin,
    Codex,
    ScheduleFolder,
    Import(ExportFormat),
    Certificate,
    Workspace,
    Backup,
    Duckdb(DuckdbSourceKind),
    Sqlite(SqliteFileIntent),
}

#[derive(Clone, Copy)]
enum ExportKind {
    Table,
    Query,
    Plugin,
}

impl ExportKind {
    fn title(self) -> &'static str {
        match self {
            Self::Table => "Export table",
            Self::Query => "Export query result",
            Self::Plugin => "Export result page",
        }
    }

    fn requires_unused_name(self) -> bool {
        matches!(self, Self::Plugin)
    }
}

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
    choose_for(
        window,
        Purpose::Export(name, format.extension().into(), ExportKind::Table),
    )
    .await
}

pub(crate) async fn choose_query(
    window: tauri::WebviewWindow,
    name: String,
    format: ExportFormat,
) -> Choice {
    choose_for(
        window,
        Purpose::Export(name, format.extension().into(), ExportKind::Query),
    )
    .await
}

pub async fn choose_import(window: tauri::WebviewWindow, format: ExportFormat) -> Choice {
    choose_for(window, Purpose::Import(format)).await
}

pub async fn choose_sqlite(window: tauri::WebviewWindow, intent: SqliteFileIntent) -> Choice {
    choose_for(window, Purpose::Sqlite(intent)).await
}

pub async fn choose_duckdb(window: tauri::WebviewWindow, kind: DuckdbSourceKind) -> Choice {
    choose_for(window, Purpose::Duckdb(kind)).await
}

pub async fn choose_backup(window: tauri::WebviewWindow) -> Choice {
    choose_for(window, Purpose::Backup).await
}

pub async fn choose_schedule_folder(window: tauri::WebviewWindow) -> Choice {
    choose_for(window, Purpose::ScheduleFolder).await
}

pub async fn choose_plugin(window: tauri::WebviewWindow) -> Choice {
    choose_for(window, Purpose::Plugin).await
}

pub async fn choose_plugin_output(
    window: tauri::WebviewWindow,
    name: String,
    extension: String,
) -> Choice {
    if extension.is_empty()
        || extension.len() > 16
        || !extension.bytes().all(|c| c.is_ascii_alphanumeric())
        || name.len() > 160
        || !name.ends_with(&format!(".{extension}"))
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_ .".contains(&c))
    {
        return Err("Invalid plugin export filename.".into());
    }
    choose_for(window, Purpose::Export(name, extension, ExportKind::Plugin)).await
}

pub async fn choose_codex(window: tauri::WebviewWindow) -> Choice {
    choose_for(window, Purpose::Codex).await
}

pub async fn choose_workspace(window: tauri::WebviewWindow) -> Choice {
    choose_for(window, Purpose::Workspace).await
}

pub async fn choose_ca(window: tauri::WebviewWindow) -> Choice {
    choose_for(window, Purpose::Certificate).await
}

async fn choose_for(window: tauri::WebviewWindow, purpose: Purpose) -> Choice {
    let parent = window.clone();
    let (reply, result) = oneshot::channel();
    window
        .run_on_main_thread(move || show(parent, purpose, reply))
        .map_err(|_| UNAVAILABLE)?;
    result.await.map_err(|_| UNAVAILABLE)?
}

#[cfg(target_os = "macos")]
fn show(parent: tauri::WebviewWindow, purpose: Purpose, reply: Reply) {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn ds_import_file(
            owner: *mut c_void,
            extension: *const c_char,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
        fn ds_duckdb_file(
            owner: *mut c_void,
            parquet: bool,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
        fn ds_sqlite_file(
            owner: *mut c_void,
            create: bool,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
        fn ds_schedule_folder(
            owner: *mut c_void,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
        fn ds_plugin_file(
            owner: *mut c_void,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
        fn ds_codex_file(
            owner: *mut c_void,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
        fn ds_workspace_folder(
            owner: *mut c_void,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
        fn ds_backup_file(
            owner: *mut c_void,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
        fn ds_export_save(
            owner: *mut c_void,
            name: *const c_char,
            extension: *const c_char,
            title: *const c_char,
            plugin: bool,
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(*mut c_void, *const c_char),
        ) -> bool;
        fn ds_profile_certificate(
            owner: *mut c_void,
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
    let Ok(owner) = parent.ns_window() else {
        let _ = reply.send(Err(UNAVAILABLE.into()));
        return;
    };
    let ctx = Box::into_raw(Box::new(reply)).cast();
    let opened = match purpose {
        Purpose::Import(format) => {
            let extension = CString::new(format.extension()).expect("Static format extension");
            unsafe { ds_import_file(owner, extension.as_ptr(), ctx, finish) }
        }
        Purpose::Duckdb(kind) => unsafe {
            ds_duckdb_file(owner, kind == DuckdbSourceKind::Parquet, ctx, finish)
        },
        Purpose::Sqlite(intent) => unsafe {
            ds_sqlite_file(owner, intent == SqliteFileIntent::Create, ctx, finish)
        },
        Purpose::Plugin => unsafe { ds_plugin_file(owner, ctx, finish) },
        Purpose::Codex => unsafe { ds_codex_file(owner, ctx, finish) },
        Purpose::ScheduleFolder => unsafe { ds_schedule_folder(owner, ctx, finish) },
        Purpose::Workspace => unsafe { ds_workspace_folder(owner, ctx, finish) },
        Purpose::Backup => unsafe { ds_backup_file(owner, ctx, finish) },
        Purpose::Certificate => unsafe { ds_profile_certificate(owner, ctx, finish) },
        Purpose::Export(name, extension, kind) => {
            let title = CString::new(kind.title()).expect("Static export dialog title");
            match (CString::new(name), CString::new(extension)) {
                (Ok(name), Ok(ext)) => unsafe {
                    ds_export_save(
                        owner,
                        name.as_ptr(),
                        ext.as_ptr(),
                        title.as_ptr(),
                        kind.requires_unused_name(),
                        ctx,
                        finish,
                    )
                },
                _ => false,
            }
        }
    };
    if !opened {
        let _ = unsafe { Box::from_raw(ctx.cast::<Reply>()) }.send(Err(UNAVAILABLE.into()));
    }
}

#[cfg(target_os = "linux")]
fn show(parent: tauri::WebviewWindow, purpose: Purpose, reply: Reply) {
    use gtk::{FileChooserAction, FileChooserNative, FileFilter, ResponseType, prelude::*};
    let Ok(window) = parent.gtk_window() else {
        let _ = reply.send(Err(UNAVAILABLE.into()));
        return;
    };
    let (title, action, accept) = match &purpose {
        Purpose::ScheduleFolder => (
            "Choose schedule output folder",
            FileChooserAction::SelectFolder,
            "Choose",
        ),
        Purpose::Plugin => ("Choose formatter plugin", FileChooserAction::Open, "Open"),
        Purpose::Codex => ("Choose Codex executable", FileChooserAction::Open, "Choose"),
        Purpose::Import(_) => ("Choose import file", FileChooserAction::Open, "Open"),
        Purpose::Duckdb(DuckdbSourceKind::Database) => {
            ("Choose DuckDB database", FileChooserAction::Open, "Open")
        }
        Purpose::Duckdb(DuckdbSourceKind::Parquet) => {
            ("Choose Parquet file", FileChooserAction::Open, "Open")
        }
        Purpose::Sqlite(SqliteFileIntent::Open) => {
            ("Choose SQLite database", FileChooserAction::Open, "Open")
        }
        Purpose::Sqlite(SqliteFileIntent::Create) => (
            "Choose new SQLite database location",
            FileChooserAction::Save,
            "Choose location",
        ),
        Purpose::Backup => (
            "Choose backup archive",
            FileChooserAction::Save,
            "Choose location",
        ),
        Purpose::Workspace => (
            "Open workspace folder",
            FileChooserAction::SelectFolder,
            "Open",
        ),
        Purpose::Certificate => ("Choose CA certificate", FileChooserAction::Open, "Open"),
        Purpose::Export(_, _, kind) => (
            kind.title(),
            FileChooserAction::Save,
            if kind.requires_unused_name() {
                "Choose"
            } else {
                "Save"
            },
        ),
    };
    let dialog = FileChooserNative::new(
        Some(title),
        Some(&window),
        action,
        Some(accept),
        Some("Cancel"),
    );
    dialog.set_local_only(true);
    if matches!(purpose, Purpose::Plugin) {
        let filter = FileFilter::new();
        filter.set_name(Some("DataStratum plugin"));
        filter.add_pattern("*.dsplugin");
        dialog.add_filter(filter);
    }
    if let Purpose::Import(format) = &purpose {
        let filter = FileFilter::new();
        filter.set_name(Some(&format.extension().to_uppercase()));
        filter.add_pattern(&format!("*.{}", format.extension()));
        filter.add_pattern(&format!("*.{}", format.extension().to_uppercase()));
        dialog.add_filter(filter);
    }
    if matches!(purpose, Purpose::Sqlite(SqliteFileIntent::Create)) {
        dialog.set_current_name("database.sqlite3");
    }
    if matches!(purpose, Purpose::Backup) {
        dialog.set_current_name("database.dump");
    }
    if let Purpose::Export(name, extension, kind) = purpose {
        dialog.set_do_overwrite_confirmation(!kind.requires_unused_name());
        dialog.set_current_name(&name);
        let filter = FileFilter::new();
        filter.set_name(Some(&extension.to_uppercase()));
        filter.add_pattern(&format!("*.{}", extension));
        dialog.add_filter(filter);
    }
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
fn show(parent: tauri::WebviewWindow, purpose: Purpose, reply: Reply) {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let Ok(window) = parent.hwnd() else {
        let _ = reply.send(Err(UNAVAILABLE.into()));
        return;
    };
    let opening = matches!(
        purpose,
        Purpose::Certificate
            | Purpose::Plugin
            | Purpose::Codex
            | Purpose::Import(_)
            | Purpose::Duckdb(_)
            | Purpose::Sqlite(SqliteFileIntent::Open)
    );
    let output_extension;
    let (name, ext, filter, title, flags) = match purpose {
        Purpose::Plugin => (
            String::new(),
            "dsplugin",
            "DataStratum plugin\0*.dsplugin\0\0".into(),
            "Choose formatter plugin",
            OFN_FILEMUSTEXIST,
        ),
        Purpose::Codex => (
            String::new(),
            "",
            "Codex\0codex.exe;codex.cmd\0\0".into(),
            "Choose Codex executable",
            OFN_FILEMUSTEXIST,
        ),
        Purpose::Workspace | Purpose::ScheduleFolder => {
            let title = if matches!(purpose, Purpose::Workspace) {
                "Open workspace folder"
            } else {
                "Choose schedule output folder"
            };
            let _ = reply.send(workspace_folder_win(window.0, title));
            return;
        }
        Purpose::Import(format) => (
            String::new(),
            format.extension(),
            format!(
                "{}\0*.{}\0All files\0*.*\0\0",
                format.extension().to_uppercase(),
                format.extension()
            ),
            "Choose import file",
            OFN_FILEMUSTEXIST,
        ),
        Purpose::Duckdb(kind) => (
            String::new(),
            "",
            "All files\0*.*\0\0".into(),
            if kind == DuckdbSourceKind::Parquet {
                "Choose Parquet file"
            } else {
                "Choose DuckDB database"
            },
            OFN_FILEMUSTEXIST,
        ),
        Purpose::Sqlite(intent) => (
            if opening {
                String::new()
            } else {
                "database.sqlite3".into()
            },
            "",
            "All files\0*.*\0\0".into(),
            if intent == SqliteFileIntent::Open {
                "Choose SQLite database"
            } else {
                "Choose new SQLite database location"
            },
            if opening {
                OFN_FILEMUSTEXIST
            } else {
                OFN_NOTESTFILECREATE
            },
        ),
        Purpose::Backup => (
            "database.dump".into(),
            "dump",
            "PostgreSQL archive\0*.dump\0All files\0*.*\0\0".into(),
            "Choose backup archive",
            OFN_NOTESTFILECREATE,
        ),
        Purpose::Certificate => (
            String::new(),
            "",
            "PEM certificates\0*.pem;*.crt;*.cer\0All files\0*.*\0\0".into(),
            "Choose CA certificate",
            OFN_FILEMUSTEXIST,
        ),
        Purpose::Export(name, extension, kind) => {
            output_extension = extension;
            let ext = output_extension.as_str();
            (
                name,
                ext,
                format!("{}\0*.{}\0\0", ext.to_uppercase(), ext),
                kind.title(),
                OFN_NOTESTFILECREATE
                    | if kind.requires_unused_name() {
                        0
                    } else {
                        OFN_OVERWRITEPROMPT
                    },
            )
        }
    };
    let title = title.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let filter = filter.encode_utf16().collect::<Vec<_>>();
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
        lpstrTitle: title.as_ptr(),
        nFilterIndex: 1,
        lpstrDefExt: if ext.is_empty() {
            std::ptr::null()
        } else {
            suffix.as_ptr()
        },
        Flags: OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | flags,
        ..Default::default()
    };
    let selected = if opening {
        unsafe { GetOpenFileNameW(&mut params) }
    } else {
        unsafe { GetSaveFileNameW(&mut params) }
    };
    let choice = if selected != 0 {
        let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        Ok(Some(PathBuf::from(OsString::from_wide(&buffer[..len]))))
    } else if unsafe { CommDlgExtendedError() } == 0 {
        Ok(None)
    } else {
        Err(UNAVAILABLE.into())
    };
    let _ = reply.send(choice);
}

#[cfg(windows)]
fn workspace_folder_win(owner: windows_sys::Win32::Foundation::HWND, title: &str) -> Choice {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{
            BIF_NEWDIALOGSTYLE, BIF_NONEWFOLDERBUTTON, BIF_RETURNONLYFSDIRS, BROWSEINFOW,
            GPFIDL_DEFAULT, SHBrowseForFolderW, SHGetPathFromIDListEx,
        },
    };
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    let mut display = [0u16; 260];
    let selection = BROWSEINFOW {
        hwndOwner: owner,
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_NONEWFOLDERBUTTON,
        ..Default::default()
    };
    let item = unsafe { SHBrowseForFolderW(&selection) };
    if item.is_null() {
        return Ok(None);
    }
    let mut path = vec![0u16; 32768];
    let resolved = unsafe {
        SHGetPathFromIDListEx(item, path.as_mut_ptr(), path.len() as u32, GPFIDL_DEFAULT)
    };
    unsafe {
        CoTaskMemFree(item.cast());
    }
    if resolved == 0 {
        return Err(UNAVAILABLE.into());
    }
    let end = path.iter().position(|&unit| unit == 0).ok_or(UNAVAILABLE)?;
    Ok(Some(PathBuf::from(OsString::from_wide(&path[..end]))))
}
