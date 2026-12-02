use crate::{CAPABILITY, MAX_INPUT, MAX_OUTPUT, MAX_ROWS, Package, Result, VERSION};
use datastratum_core::{Column, Row};
use serde::{Deserialize, Serialize};
use std::{io::Write, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::watch,
};

const TIMEOUT: Duration = Duration::from_secs(20);
const HANDSHAKE: Duration = Duration::from_secs(4);
const BAD: &str = "The native formatter returned an invalid protocol message.";
const CRASH: &str = "The native formatter stopped before completing the export.";
pub const CANCELLED: &str = "The export was cancelled.";

#[derive(Serialize)]
pub struct Input {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
}
struct InputBuffer(Vec<u8>);
impl Write for InputBuffer {
    fn write(&mut self, value: &[u8]) -> std::io::Result<usize> {
        if value.len() > MAX_INPUT - self.0.len() {
            return Err(std::io::Error::other("input too large"));
        }
        self.0.extend_from_slice(value);
        Ok(value.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Input {
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.columns.is_empty()
            || self.columns.len() > 256
            || self.rows.len() > MAX_ROWS
            || self.rows.iter().any(|r| r.len() != self.columns.len())
        {
            return Err("The result page exceeds the formatter row or column limit.");
        }
        let mut data = InputBuffer(Vec::new());
        serde_json::to_writer(&mut data, self)
            .map_err(|_| "The result page exceeds the 2 MiB formatter input limit.")?;
        Ok(data.0)
    }
}
pub struct Output {
    pub bytes: Vec<u8>,
    pub rows: u32,
}

async fn frame(read: &mut BufReader<ChildStdout>, limit: usize) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let buf = read.fill_buf().await.map_err(|_| CRASH)?;
        if buf.is_empty() {
            return Err(CRASH);
        }
        let end = buf.iter().position(|b| *b == b'\n');
        let n = end.unwrap_or(buf.len());
        if n + line.len() > limit {
            return Err(BAD);
        }
        line.extend_from_slice(&buf[..n]);
        read.consume(n + usize::from(end.is_some()));
        if end.is_some() {
            return Ok(line);
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    protocol: u32,
    capabilities: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    rows: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Finish {
    rows: u32,
    text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply<T> {
    jsonrpc: String,
    id: u8,
    result: T,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Notice {
    jsonrpc: String,
    method: String,
    params: Progress,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RpcError {
    code: i32,
    message: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Failure {
    jsonrpc: String,
    id: u8,
    error: RpcError,
}
async fn protocol(
    send: &mut ChildStdin,
    mut read: BufReader<ChildStdout>,
    input: &[u8],
    rows: u32,
    progress: &mut impl FnMut(u32),
) -> Result<Output> {
    send.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"minVersion\":1,\"maxVersion\":1}}\n").await.map_err(|_|CRASH)?;
    let reply = tokio::time::timeout(HANDSHAKE, frame(&mut read, 4096))
        .await
        .map_err(|_| "The plugin handshake timed out.")??;
    let reply: Reply<Hello> = serde_json::from_slice(&reply).map_err(|_| BAD)?;
    if reply.jsonrpc != "2.0"
        || reply.id != 1
        || reply.result.protocol != VERSION
        || reply.result.capabilities != [CAPABILITY]
    {
        return Err("The worker did not negotiate the required formatter protocol and capability.");
    }
    send.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"format\",\"params\":")
        .await
        .map_err(|_| CRASH)?;
    send.write_all(input).await.map_err(|_| CRASH)?;
    send.write_all(b"}\n").await.map_err(|_| CRASH)?;
    let mut reported = 0;
    let mut remaining = MAX_OUTPUT * 2 + 128 * 1024;
    for _ in 0..=128 {
        let wire = frame(&mut read, remaining.min(MAX_OUTPUT * 2 + 4096)).await?;
        remaining = remaining.checked_sub(wire.len() + 1).ok_or(BAD)?;
        if let Ok(notice) = serde_json::from_slice::<Notice>(&wire) {
            if wire.len() > 1024
                || notice.jsonrpc != "2.0"
                || notice.method != "progress"
                || notice.params.rows < reported
                || notice.params.rows > rows
            {
                return Err(BAD);
            }
            reported = notice.params.rows;
            progress(reported);
            continue;
        }
        if let Ok(failure) = serde_json::from_slice::<Failure>(&wire) {
            if failure.jsonrpc == "2.0"
                && failure.id == 2
                && failure.error.message.len() <= 256
                && failure.error.code < 0
            {
                return Err("The formatter reported a structured export error.");
            }
            return Err(BAD);
        }
        let reply: Reply<Finish> = serde_json::from_slice(&wire).map_err(|_| BAD)?;
        if reply.jsonrpc != "2.0"
            || reply.id != 2
            || reply.result.rows != rows
            || reply.result.text.len() > MAX_OUTPUT
        {
            return Err(BAD);
        }
        let bytes = reply.result.text.into_bytes();
        if !read.fill_buf().await.map_err(|_| CRASH)?.is_empty() {
            return Err(BAD);
        }
        return Ok(Output { bytes, rows });
    }
    Err(BAD)
}

pub async fn run(
    package: Package,
    input: Input,
    mut cancel: watch::Receiver<bool>,
    mut progress: impl FnMut(u32),
) -> Result<Output> {
    let rows = input.rows.len() as u32;
    let data = input.encode()?;
    if *cancel.borrow() {
        return Err(CANCELLED);
    }
    let (temp, path) = tokio::task::spawn_blocking(move || {
        let dir = tempfile::Builder::new()
            .prefix("datastratum-worker-")
            .tempdir()
            .map_err(|_| CRASH)?;
        let path = dir.path().join(if cfg!(windows) {
            "formatter.exe"
        } else {
            "formatter"
        });
        let mut file = std::fs::File::create_new(&path).map_err(|_| CRASH)?;
        file.write_all(package.executable()).map_err(|_| CRASH)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o700))
                .map_err(|_| CRASH)?;
        }
        Ok::<_, &'static str>((dir, path))
    })
    .await
    .map_err(|_| CRASH)??;
    let mut command = Command::new(&path);
    command
        .current_dir(temp.path())
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    if *cancel.borrow() {
        return Err(CANCELLED);
    }
    let mut child = command
        .spawn()
        .map_err(|_| "The verified executable could not be started on this host.")?;
    let group = Group::attach(&child)?;
    let mut stdin = child.stdin.take().ok_or(CRASH)?;
    let read = BufReader::new(child.stdout.take().ok_or(CRASH)?);
    let result = tokio::select! {biased;
        _=cancel.wait_for(|v|*v)=>Err(CANCELLED),
        result=tokio::time::timeout(TIMEOUT,protocol(&mut stdin,read,&data,rows,&mut progress))=>result.unwrap_or(Err("The native formatter exceeded its deadline.")),
    };
    if matches!(result, Err(CANCELLED)) {
        let _ = tokio::time::timeout(
            Duration::from_millis(100),
            stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"cancel\",\"params\":{\"id\":2}}\n"),
        )
        .await;
    }
    drop(stdin);
    if result.is_err() {
        group.stop();
        let _ = child.start_kill();
    }
    let exit = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
    if result.is_ok() && !matches!(exit,Ok(Ok(status)) if status.success()) {
        return Err(CRASH);
    }
    result
}
#[cfg(unix)]
struct Group(libc::pid_t);
#[cfg(unix)]
impl Group {
    fn attach(child: &Child) -> Result<Self> {
        Ok(Self(child.id().ok_or(CRASH)? as libc::pid_t))
    }
    fn stop(&self) {
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}
#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        self.stop();
    }
}
#[cfg(windows)]
struct Group(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
unsafe impl Send for Group {}
#[cfg(windows)]
impl Group {
    fn attach(child: &Child) -> Result<Self> {
        use windows_sys::Win32::System::JobObjects::*;
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(CRASH);
        }
        let group = Self(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        } == 0
            || unsafe { AssignProcessToJobObject(job, child.raw_handle().ok_or(CRASH)?) } == 0
        {
            return Err(CRASH);
        }
        Ok(group)
    }
    fn stop(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}
#[cfg(windows)]
impl Drop for Group {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}
