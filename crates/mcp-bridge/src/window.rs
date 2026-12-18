use std::{
    io::{self, Read},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, Command},
};

pub(crate) async fn open(code: String) -> io::Result<Child> {
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut cmd = Command::new(std::env::current_exe()?);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW, keep the visible native pairing dialog.
    let mut child = cmd
        .arg("--pairing-window")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let stdin = child.stdin.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
    stdin.write_all(code.as_bytes()).await?;
    // Keep the private pipe open: abrupt parent termination also retires the helper.
    Ok(child)
}

/// The `--pairing-window` helper process: show the code read from stdin.
pub fn present() -> i32 {
    let mut bytes = [0u8; 7];
    if std::io::stdin().read_exact(&mut bytes[..6]).is_err()
        || !bytes[..6].iter().all(u8::is_ascii_digit)
    {
        return 1;
    }
    std::thread::spawn(|| {
        let _ = std::io::stdin().read(&mut [0]);
        std::process::exit(0)
    });
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(90));
        std::process::exit(0)
    });
    // Test seam for automated checks without a display: record that this
    // helper would show a window (never the code) and wait to be closed.
    if let Some(directory) = std::env::var_os("DATASTRATUM_MCP_TEST_WINDOW_DIR") {
        let marker = std::path::Path::new(&directory).join(std::process::id().to_string());
        if std::fs::write(marker, b"").is_err() {
            return 1;
        }
        loop {
            std::thread::park();
        }
    }
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn datastratum_pairing(code: *const std::ffi::c_char) -> std::ffi::c_int;
        }
        unsafe { datastratum_pairing(bytes.as_ptr().cast()) }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MB_ICONINFORMATION, MB_OK, MB_TOPMOST, MessageBoxW,
        };
        let text = format!(
            "Enter this code in DataStratum\n\n{}\n\nExpires in 90 seconds.",
            std::str::from_utf8(&bytes[..6]).unwrap()
        );
        let message: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = "DataStratum pairing"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONINFORMATION | MB_TOPMOST,
            );
        }
        0
    }
}
