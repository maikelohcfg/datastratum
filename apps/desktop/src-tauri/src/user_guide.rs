//! Open only the built-in documentation topics in the system browser.
//! The WebView supplies a topic ID, never a URL, file path or command.
use std::sync::LazyLock;

static TOPICS: LazyLock<Option<serde_json::Value>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../src/help-topics.json")).ok());
const BASE: &str = "https://maikelohcfg.github.io/datastratum/";

fn address(topic: &str) -> Option<String> {
    let path = TOPICS.as_ref()?.get(topic)?.get("path")?.as_str()?;
    Some(format!("{BASE}{path}"))
}

#[tauri::command]
pub(crate) async fn open_user_guide(topic: String) -> Result<(), ()> {
    address(&topic).ok_or(())?;
    tauri::async_runtime::spawn_blocking(move || launch(&topic))
        .await
        .map_err(|_| ())?
}

#[cfg(target_os = "macos")]
fn launch(topic: &str) -> Result<(), ()> {
    std::process::Command::new("/usr/bin/open")
        .arg(address(topic).ok_or(())?)
        .env_clear()
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|_| ())?
        .success()
        .then_some(())
        .ok_or(())
}

// A browser process can inherit launcher credentials even though the URL
// contains none. Never alter the running workbench's environment.
#[cfg(target_os = "linux")]
fn browser_context() -> gtk::gio::AppLaunchContext {
    use gtk::gio::{AppLaunchContext, prelude::AppLaunchContextExt};
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let context = AppLaunchContext::new();
    for variable in context.environment() {
        let key = OsStr::from_bytes(variable.as_bytes().split(|b| *b == b'=').next().unwrap());
        if !matches!(
            key.to_str(),
            Some(
                "HOME"
                    | "USER"
                    | "LOGNAME"
                    | "LANG"
                    | "LC_ALL"
                    | "LC_CTYPE"
                    | "DISPLAY"
                    | "WAYLAND_DISPLAY"
                    | "XAUTHORITY"
                    | "XDG_RUNTIME_DIR"
                    | "XDG_SESSION_TYPE"
                    | "XDG_CURRENT_DESKTOP"
                    | "XDG_CONFIG_HOME"
                    | "XDG_DATA_HOME"
                    | "DBUS_SESSION_BUS_ADDRESS"
            )
        ) {
            context.unsetenv(key);
        }
    }
    context.setenv("PATH", "/usr/local/bin:/usr/bin:/bin");
    context
}

#[cfg(target_os = "linux")]
fn launch(topic: &str) -> Result<(), ()> {
    gtk::gio::AppInfo::launch_default_for_uri(&address(topic).ok_or(())?, Some(&browser_context()))
        .map_err(|_| ())
}

// ShellExecuteW has no environment argument. Run it in a short-lived copy of
// this executable, before any Tauri initialization or database/credential work.
// The helper receives only the same topic ID and a desktop environment.
#[cfg(windows)]
const WINDOWS_ENV: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "WINDIR",
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
    "TEMP",
    "TMP",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "CommonProgramFiles",
];

#[cfg(windows)]
const HELPER: &str = "--open-user-guide";

#[cfg(windows)]
fn launch(topic: &str) -> Result<(), ()> {
    use std::process::{Command, Stdio};
    let binary = std::env::current_exe().map_err(|_| ())?;
    let mut command = Command::new(&binary);
    command.env_clear();
    for key in WINDOWS_ENV {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .current_dir(binary.parent().ok_or(())?)
        .args([HELPER, topic])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| ())?
        .success()
        .then_some(())
        .ok_or(())
}

#[cfg(windows)]
pub(crate) fn helper_exit_code(args: &[std::ffi::OsString]) -> Option<i32> {
    if args.first()?.as_os_str() != HELPER {
        return None;
    }
    let [_, topic] = args else { return Some(1) };
    let Some(url) = topic.to_str().and_then(address) else {
        return Some(1);
    };
    if !std::env::vars_os().all(|(key, _)| {
        WINDOWS_ENV
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(std::ffi::OsStr::new(allowed)))
    }) {
        return Some(1);
    }
    Some(if open_windows(&url).is_ok() { 0 } else { 1 })
}

#[cfg(windows)]
fn open_windows(url: &str) -> Result<(), ()> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        },
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };

    // SAFETY: initialize COM on the helper thread for shell extensions.
    if unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    } < 0
    {
        return Err(());
    }

    let url: Vec<u16> = url.encode_utf16().chain([0]).collect();
    // SAFETY: the sole string is NUL-terminated and lives through the call.
    // ShellExecuteW returns a value greater than 32 on success.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            null(),
            url.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    // SAFETY: paired with the successful initialization on this thread above.
    unsafe { CoUninitialize() };
    (result as isize > 32).then_some(()).ok_or(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn browser_does_not_inherit_the_connection_environment() {
        use gtk::gio::prelude::AppLaunchContextExt;
        let env = browser_context().environment();
        assert!(
            env.iter()
                .any(|item| item == "PATH=/usr/local/bin:/usr/bin:/bin")
        );
        assert!(env.iter().all(|item| {
            let variable = item.to_string_lossy();
            ![
                "PGPASSWORD=",
                "MSSQL_PASSWORD=",
                "REDIS_PASSWORD=",
                "DATASTRATUM_",
                "CARGO_",
            ]
            .iter()
            .any(|name| variable.starts_with(name))
        }));
    }

    #[cfg(windows)]
    #[test]
    fn helper_rejects_untrusted_input_and_inherited_secrets() {
        assert_eq!(
            helper_exit_code(&[HELPER.into(), "https://example.org".into()]),
            Some(1)
        );
        assert_eq!(
            helper_exit_code(&[HELPER.into(), "keys".into(), "extra".into()]),
            Some(1)
        );
        assert_eq!(helper_exit_code(&["--connect-env".into()]), None);
        for name in [
            "PGPASSWORD",
            "MSSQL_PASSWORD",
            "REDIS_PASSWORD",
            "DATASTRATUM_STATE_DIR",
        ] {
            assert!(!WINDOWS_ENV.iter().any(|key| key.eq_ignore_ascii_case(name)));
        }
    }

    #[test]
    fn only_compiled_in_help_topics_can_open() {
        for input in [
            "",
            "keys?user=1",
            "https://example.org/",
            "../",
            "file:///tmp/a",
            "keys\0",
        ] {
            assert!(address(input).is_none());
        }
        assert_eq!(
            address("keys").unwrap(),
            format!("{BASE}guide/documents-and-keys.html#browse-redis-and-valkey-keys")
        );
        for id in TOPICS.as_ref().unwrap().as_object().unwrap().keys() {
            let link = address(id).unwrap();
            let url = tauri::Url::parse(&link).unwrap();
            assert!(url.as_str().starts_with(BASE));
            assert!(url.path().ends_with(".html"));
            assert!(url.query().is_none());
            assert_eq!(url.as_str(), link);
        }
    }
}
