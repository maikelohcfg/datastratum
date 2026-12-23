//! Experimental adapter for the user's installed Codex CLI through `codex app-server`.
//!
//! The protocol is JSON-RPC without the `jsonrpc` member, one JSON object per line over stdio.
//! Message shapes follow the schema emitted by `codex app-server generate-json-schema`
//! (`--experimental` adds `dynamicTools`, which requires `capabilities.experimentalApi`).
//!
//! DataStratum starts the user's own executable under the user's own login and never reads
//! Codex credential files. Codex runs in a read-only sandbox in an empty private temporary
//! directory with its shell, apps, plugins, MCP servers, web search and other built-in
//! abilities disabled. Every command, file-change, permission or elicitation request is
//! refused. Codex can only produce text and call the tools DataStratum offers.
use crate::http::{config_error, unavailable};
use crate::provider::{
    Completion, Conversation, Message, ModelDescriptor, Prepared, RateLimit, StopReason,
    StreamEvent, ToolUse, Usage, protocol,
};
use crate::{Delivery, ProviderError, Recipient};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::{Instant, timeout_at};

/// The Codex CLI release this adapter was generated against and verified with.
pub const CODEX_TESTED_VERSION: &str = "0.159.2";
const MINIMUM: (u64, u64, u64) = (0, 159, 0);
const LINE_LIMIT: usize = 4 * 1024 * 1024;
/// Total bytes of unrequested messages held while waiting for a response.
const BACKLOG_LIMIT: usize = 4 * 1024 * 1024;
const BACKLOG_MESSAGES: usize = 4096;
const START_TIMEOUT: Duration = Duration::from_secs(30);
const TURN_TIMEOUT: Duration = Duration::from_secs(180);
const TEXT_LIMIT: usize = 64 * 1024;
/// Distinct agent-message items kept per turn, and the longest item ID accepted.
const TEXT_ITEMS: usize = 64;
const ITEM_ID_LIMIT: usize = 256;

/// Built-in Codex abilities DataStratum disables. Each name is a stable feature in the tested
/// release; an unknown name makes the app server refuse to start, which fails clearly.
const DISABLED_FEATURES: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "apps",
    "browser_use",
    "computer_use",
    "image_generation",
    "memories",
    "multi_agent",
    "hooks",
    "plugins",
    "view_image",
    "tool_suggest",
];
const CONFIG_OVERRIDES: &[&str] = &[
    "mcp_servers={}",
    "web_search=\"disabled\"",
    "project_doc_max_bytes=0",
];
/// Environment passed to Codex. Everything else, including DataStratum settings, is withheld.
const ENVIRONMENT: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "CODEX_HOME",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "all_proxy",
    "SYSTEMROOT",
    "SystemRoot",
    "WINDIR",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "TEMP",
    "TMP",
    "COMSPEC",
    "PATHEXT",
];

fn incompatible() -> ProviderError {
    ProviderError::new(
        "codex_incompatible",
        "The installed Codex CLI does not support the app-server protocol DataStratum uses.",
        Delivery::Unsent,
    )
}
fn login_required() -> ProviderError {
    ProviderError::new(
        "codex_login_required",
        "Sign in to the Codex CLI first. DataStratum uses your existing Codex login.",
        Delivery::Unsent,
    )
}
fn session_lost() -> ProviderError {
    ProviderError::new(
        "codex_session_lost",
        "The Codex session for this turn has ended. Start a new turn.",
        Delivery::Unsent,
    )
}
fn ability_used() -> ProviderError {
    ProviderError::new(
        "codex_ability_used",
        "Codex used an ability DataStratum does not grant. The session was stopped.",
        Delivery::Received,
    )
}
fn invalid() -> ProviderError {
    ProviderError::new(
        "invalid_context",
        "The selected prompt or metadata scope is invalid.",
        Delivery::Unsent,
    )
}

#[derive(Default)]
struct Status {
    started: bool,
    /// `callId` of the dynamic tool call awaiting a reviewed result.
    pending: Option<String>,
}

/// One Codex app-server process and thread, shared by the requests of a single exchange.
#[derive(Default)]
pub(crate) struct Session {
    live: tokio::sync::Mutex<Option<Live>>,
    status: Mutex<Status>,
    shell_for_denial_test: bool,
}

impl crate::provider::Session {
    /// Test-only: keep Codex's shell tool enabled so a verification can show that DataStratum
    /// refuses the resulting command approval. Never use this for product requests.
    #[doc(hidden)]
    pub fn codex_shell_for_denial_test() -> Self {
        Self {
            codex: std::sync::Arc::new(Session {
                shell_for_denial_test: true,
                ..Session::default()
            }),
        }
    }
}

struct Live {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
    thread: Option<String>,
    turn: Option<String>,
    /// JSON-RPC id of the pending `item/tool/call` request.
    pending: Option<Value>,
    texts: Vec<(String, String)>,
    /// Messages that arrived while waiting for a response, processed by the next pump.
    backlog: std::collections::VecDeque<(Value, usize)>,
    backlog_bytes: usize,
    directory: PathBuf,
    group: group::Group,
}

impl Drop for Live {
    fn drop(&mut self) {
        // Codex and anything it started are stopped together, then the working directory goes.
        self.group.terminate();
        let _ = self.child.start_kill();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn private_directory() -> Result<PathBuf, ProviderError> {
    use std::hash::{BuildHasher, Hasher};
    for attempt in 0..8u64 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(attempt);
        hasher.write_u32(std::process::id());
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default(),
        );
        let path = std::env::temp_dir().join(format!("datastratum-codex-{:016x}", hasher.finish()));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        if builder.create(&path).is_ok() {
            return std::fs::canonicalize(&path).map_err(|_| unavailable());
        }
    }
    Err(unavailable())
}

fn version(user_agent: &str) -> Option<(u64, u64, u64)> {
    let version = user_agent
        .split_once('/')?
        .1
        .split([' ', '-', '+'])
        .next()?;
    let mut parts = version.split('.').map(|p| p.parse::<u64>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// Codex and every process it starts, so they can be stopped together on drop, cancellation and
/// application exit. Unix uses a new process group; Windows uses a job object that also kills its
/// processes when DataStratum's handle closes.
mod group {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[cfg(unix)]
    type Raw = i32;
    #[cfg(windows)]
    type Raw = usize;
    #[cfg(not(any(unix, windows)))]
    type Raw = ();

    static LIVE: Mutex<Option<HashMap<u64, Raw>>> = Mutex::new(None);
    static NEXT: AtomicU64 = AtomicU64::new(0);
    /// Set by [`terminate_all`] under `LIVE`'s lock, and read only under it: a Codex
    /// process started after the exit's sweep is ended instead of adopted.
    static ENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn live<T>(f: impl FnOnce(&mut HashMap<u64, Raw>) -> T) -> T {
        let mut guard = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        f(guard.get_or_insert_with(HashMap::new))
    }

    pub(super) fn configure(command: &mut tokio::process::Command) {
        #[cfg(unix)]
        command.process_group(0);
        // Codex starts suspended and runs only after it is inside its job, so nothing it starts
        // can be created outside the job.
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_SUSPENDED);
        #[cfg(not(any(unix, windows)))]
        let _ = command;
    }

    pub(super) struct Group(Option<u64>);

    impl Group {
        pub(super) fn adopt(child: &tokio::process::Child) -> Option<Self> {
            #[cfg(unix)]
            let raw = i32::try_from(child.id()?).ok()?;
            #[cfg(windows)]
            let raw = {
                let pid = child.id()?;
                let job = windows::job(child.raw_handle()?)?;
                if !windows::resume(pid) {
                    kill(job);
                    return None;
                }
                job
            };
            #[cfg(not(any(unix, windows)))]
            let raw = {
                let _ = child;
                return None;
            };
            let token = NEXT.fetch_add(1, Ordering::Relaxed);
            if !live(|m| !ENDED.load(Ordering::Acquire) && m.insert(token, raw).is_none()) {
                kill(raw);
                return None;
            }
            Some(Self(Some(token)))
        }

        pub(super) fn terminate(&mut self) {
            if let Some(raw) = self.0.take().and_then(|t| live(|m| m.remove(&t))) {
                kill(raw);
            }
        }

        #[cfg(all(test, unix))]
        pub(super) fn id(&self) -> Option<i32> {
            self.0.and_then(|t| live(|m| m.get(&t).copied()))
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            self.terminate();
        }
    }

    /// Stop every running Codex process group, and every one started later. Called when
    /// the application exits.
    pub fn terminate_all() {
        let all = live(|m| {
            ENDED.store(true, Ordering::Release);
            std::mem::take(m)
        });
        for (_, raw) in all {
            kill(raw);
        }
    }

    /// Tests: undo [`terminate_all`]'s seal for the tests that run after it.
    #[cfg(test)]
    pub(super) fn reopen() {
        live(|_| ENDED.store(false, Ordering::Release));
    }

    #[cfg(unix)]
    fn kill(group: Raw) {
        // A group this module created is led by Codex, so its ID is above 1. Never signal 0
        // (DataStratum's own group) or -1 (every process the user owns).
        if group <= 1 {
            return;
        }
        // SAFETY: signals a process group this module created; failure leaves nothing to clean up.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
    }

    #[cfg(windows)]
    fn kill(job: Raw) {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: the job handle was created by `windows::job` and is closed exactly once here.
        unsafe {
            TerminateJobObject(job as HANDLE, 1);
            CloseHandle(job as HANDLE);
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn kill(_: Raw) {}

    #[cfg(windows)]
    mod windows {
        use std::os::windows::io::RawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        /// A job that holds the process and kills everything in it when its handle closes.
        pub(super) fn job(process: RawHandle) -> Option<usize> {
            // SAFETY: plain Win32 calls on a handle owned by this function and a live process handle.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                ) != 0
                    && AssignProcessToJobObject(job, process as HANDLE) != 0;
                if !ok {
                    CloseHandle(job);
                    return None;
                }
                Some(job as usize)
            }
        }

        /// Resume the threads of a process started suspended. True when every thread resumed.
        pub(super) fn resume(pid: u32) -> bool {
            use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
            use windows_sys::Win32::System::Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            };
            use windows_sys::Win32::System::Threading::{
                OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
            };
            // SAFETY: plain Win32 calls; every handle opened here is closed here.
            unsafe {
                let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
                if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
                    return false;
                }
                let mut entry: THREADENTRY32 = std::mem::zeroed();
                entry.dwSize = size_of::<THREADENTRY32>() as u32;
                let (mut resumed, mut failed) = (0, false);
                let mut more = Thread32First(snapshot, &mut entry) != 0;
                while more {
                    if entry.th32OwnerProcessID == pid {
                        let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                        if thread.is_null() {
                            failed = true;
                        } else {
                            if ResumeThread(thread) == u32::MAX {
                                failed = true;
                            } else {
                                resumed += 1;
                            }
                            CloseHandle(thread);
                        }
                    }
                    more = Thread32Next(snapshot, &mut entry) != 0;
                }
                CloseHandle(snapshot);
                resumed > 0 && !failed
            }
        }
    }
}

pub use group::terminate_all as terminate_codex_processes;

/// The app-server arguments, after the executable name.
fn arguments(shell_for_test: bool) -> Vec<String> {
    let mut arguments: Vec<String> = ["app-server", "--listen", "stdio://"]
        .map(String::from)
        .into();
    for feature in DISABLED_FEATURES {
        if shell_for_test && matches!(*feature, "shell_tool" | "unified_exec") {
            continue;
        }
        arguments.extend(["--disable".into(), (*feature).to_owned()]);
    }
    for value in CONFIG_OVERRIDES {
        arguments.extend(["-c".into(), (*value).to_owned()]);
    }
    arguments
}

/// A file Windows starts as a program rather than through `cmd.exe`: its name ends in `.exe`
/// once the trailing dots and spaces Windows ignores are removed, so `codex.cmd.` or
/// `codex.cmd ` is not one.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn windows_executable(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.trim_end_matches(['.', ' ']))
        .and_then(|n| n.rsplit_once('.'))
        .is_some_and(|(stem, extension)| !stem.is_empty() && extension.eq_ignore_ascii_case("exe"))
}

/// Arguments joined into a Windows command line, quoted by the Microsoft C runtime rules that Rust
/// programs such as Codex use to split it again. Codex is started directly, never through
/// `cmd.exe`, so no other character has a meaning. `None` for an argument containing NUL.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn windows_command_line(arguments: &[String]) -> Option<String> {
    let mut line = String::new();
    for argument in arguments {
        if argument.contains('\0') {
            return None;
        }
        if !line.is_empty() {
            line.push(' ');
        }
        if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '\x0b', '"']) {
            line.push_str(argument);
            continue;
        }
        line.push('"');
        let mut backslashes = 0;
        for c in argument.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    // Backslashes before a quote are doubled and the quote itself escaped.
                    line.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                    line.push('"');
                    backslashes = 0;
                }
                c => {
                    line.extend(std::iter::repeat_n('\\', backslashes));
                    line.push(c);
                    backslashes = 0;
                }
            }
        }
        // Backslashes before the closing quote are doubled so the quote still closes.
        line.extend(std::iter::repeat_n('\\', backslashes * 2));
        line.push('"');
    }
    Some(line)
}

impl Live {
    async fn start(binary: &Path, shell_for_test: bool) -> Result<Self, ProviderError> {
        // Windows would run a batch file through `cmd.exe`; Codex is only ever an executable.
        if cfg!(windows) && !windows_executable(binary) {
            return Err(config_error());
        }
        let arguments = arguments(shell_for_test);
        #[cfg(windows)]
        let line = windows_command_line(&arguments).ok_or_else(config_error)?;
        let directory = private_directory()?;
        let mut command = Command::new(binary);
        // The command line is quoted here rather than by the standard library so that the exact
        // text Codex receives is fixed and tested on every platform.
        #[cfg(windows)]
        command.raw_arg(line);
        #[cfg(not(windows))]
        command.args(&arguments);
        command.env_clear();
        for name in ENVIRONMENT {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .current_dir(&directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Codex diagnostics can include account details; they are discarded.
            .stderr(Stdio::null())
            .kill_on_drop(true);
        group::configure(&mut command);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(_) => {
                let _ = std::fs::remove_dir_all(&directory);
                return Err(unavailable());
            }
        };
        let (Some(group), Some(stdin), Some(stdout)) = (
            group::Group::adopt(&child),
            child.stdin.take(),
            child.stdout.take(),
        ) else {
            let _ = child.start_kill();
            let _ = std::fs::remove_dir_all(&directory);
            return Err(unavailable());
        };
        let mut live = Live {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next: 0,
            thread: None,
            turn: None,
            pending: None,
            texts: vec![],
            backlog: Default::default(),
            backlog_bytes: 0,
            directory,
            group,
        };
        let deadline = Instant::now() + START_TIMEOUT;
        let init = live
            .request(
                "initialize",
                json!({"clientInfo":{"name":"datastratum","title":"DataStratum","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}}),
                deadline,
            )
            .await
            .map_err(|e| if e.code() == "codex_rpc" { incompatible() } else { e })?;
        let agent = init
            .get("userAgent")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if version(agent).is_none_or(|v| v < MINIMUM) {
            return Err(incompatible());
        }
        live.notify("initialized").await?;
        Ok(live)
    }

    async fn write(&mut self, line: &str) -> Result<(), ProviderError> {
        self.stdin
            .write_all(line.as_bytes())
            .await
            .and(self.stdin.write_all(b"\n").await)
            .and(self.stdin.flush().await)
            .map_err(|_| crate::http::unconfirmed())
    }

    async fn notify(&mut self, method: &str) -> Result<(), ProviderError> {
        self.write(&json!({"method":method}).to_string())
            .await
            .map_err(|e| e.with_delivery(Delivery::Unsent))
    }

    async fn next(&mut self, deadline: Instant) -> Result<Value, ProviderError> {
        match self.backlog.pop_front() {
            Some((message, size)) => {
                self.backlog_bytes -= size;
                Ok(message)
            }
            None => self.read(deadline).await,
        }
    }

    async fn read(&mut self, deadline: Instant) -> Result<Value, ProviderError> {
        self.read_sized(deadline).await.map(|(message, _)| message)
    }

    /// One message and the size of its line.
    async fn read_sized(&mut self, deadline: Instant) -> Result<(Value, usize), ProviderError> {
        let mut line = Vec::new();
        loop {
            let available = timeout_at(deadline, self.stdout.fill_buf())
                .await
                .map_err(|_| crate::http::unconfirmed())?
                .map_err(|_| crate::http::unconfirmed())?;
            if available.is_empty() {
                return Err(crate::http::unconfirmed());
            }
            let (used, done) = match available.iter().position(|b| *b == b'\n') {
                Some(i) => (i + 1, true),
                None => (available.len(), false),
            };
            if line.len() + used > LINE_LIMIT {
                return Err(protocol());
            }
            line.extend_from_slice(&available[..used]);
            self.stdout.consume(used);
            if done {
                let text = line.trim_ascii();
                if text.is_empty() {
                    line.clear();
                    continue;
                }
                let size = line.len();
                return serde_json::from_slice(text)
                    .map(|message| (message, size))
                    .map_err(|_| protocol());
            }
        }
    }

    /// Send a request and wait for its response. Interleaved server requests are refused.
    async fn request(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
    ) -> Result<Value, ProviderError> {
        self.next += 1;
        let id = self.next;
        self.write(&json!({"id":id,"method":method,"params":params}).to_string())
            .await?;
        loop {
            let (message, size) = self.read_sized(deadline).await?;
            if message.get("method").is_some() {
                if self.backlog.len() >= BACKLOG_MESSAGES
                    || self.backlog_bytes + size > BACKLOG_LIMIT
                {
                    return Err(backlog_exceeded());
                }
                self.backlog_bytes += size;
                self.backlog.push_back((message, size));
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(result) = message.get("result") {
                return Ok(result.clone());
            }
            return Err(ProviderError::new(
                "codex_rpc",
                "Codex rejected a protocol request.",
                Delivery::Received,
            ));
        }
    }

    async fn respond(&mut self, id: &Value, result: Value) -> Result<(), ProviderError> {
        self.write(&json!({"id":id,"result":result}).to_string())
            .await
    }

    /// Refuse every server request except DataStratum's own dynamic tools.
    async fn refuse(
        &mut self,
        message: &Value,
        events: &mut (dyn FnMut(StreamEvent) + Send),
        refused: &mut Vec<&'static str>,
    ) -> Result<(), ProviderError> {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let (ability, result) = match method {
            "item/commandExecution/requestApproval" => ("command", json!({"decision":"decline"})),
            "item/fileChange/requestApproval" => ("file_change", json!({"decision":"decline"})),
            "execCommandApproval" => (
                "command",
                json!({"decision":{"denied":{"rejection":"DataStratum does not allow commands."}}}),
            ),
            "applyPatchApproval" => (
                "file_change",
                json!({"decision":{"denied":{"rejection":"DataStratum does not allow file changes."}}}),
            ),
            "item/permissions/requestApproval" => {
                ("permissions", json!({"permissions":{},"scope":"turn"}))
            }
            "item/tool/requestUserInput" => ("user_input", json!({"answers":{}})),
            "mcpServer/elicitation/request" => ("elicitation", json!({"action":"decline"})),
            "item/tool/call" => (
                "unknown_tool",
                json!({"contentItems":[{"type":"inputText","text":"This tool is not available."}],"success":false}),
            ),
            _ => {
                self.write(
                    &json!({"id":id,"error":{"code":-32601,"message":"Not supported by DataStratum."}})
                        .to_string(),
                )
                .await?;
                events(StreamEvent::Refused("unsupported_request"));
                refused.push("unsupported_request");
                return Ok(());
            }
        };
        self.respond(&id, result).await?;
        events(StreamEvent::Refused(ability));
        refused.push(ability);
        Ok(())
    }

    fn text(&self) -> String {
        self.texts
            .iter()
            .map(|(_, t)| t.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Process the turn until DataStratum must act: a dynamic tool call or the end of the turn.
    async fn pump(
        &mut self,
        tools: &[String],
        events: &mut (dyn FnMut(StreamEvent) + Send),
        deadline: Instant,
    ) -> Result<Completion, ProviderError> {
        let mut completion = Completion::new();
        let mut failure: Option<ProviderError> = None;
        loop {
            let message = self.next(deadline).await?;
            let method = message
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let ours = params.get("threadId").and_then(Value::as_str) == self.thread.as_deref();
            if message.get("id").is_some() && !method.is_empty() {
                let tool = params
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if method == "item/tool/call" && ours && tools.iter().any(|t| t == tool) {
                    let call_id = params
                        .get("callId")
                        .and_then(Value::as_str)
                        .filter(|id| {
                            !id.is_empty()
                                && id.len() <= 128
                                && id
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                        })
                        .ok_or_else(protocol)?
                        .to_owned();
                    let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
                    let arguments =
                        RawValue::from_string(arguments.to_string()).map_err(|_| protocol())?;
                    let call = ToolUse {
                        id: Some(call_id),
                        name: tool.to_owned(),
                        arguments,
                        index: None,
                    };
                    events(StreamEvent::ToolCall(call.clone()));
                    self.pending = message.get("id").cloned();
                    completion.text = self.text();
                    completion.calls.push(call);
                    completion.stop = StopReason::ToolUse;
                    return Ok(completion);
                }
                self.refuse(&message, events, &mut completion.refused)
                    .await?;
                continue;
            }
            if !ours {
                if method == "account/rateLimits/updated" {
                    let rate = rate_limit(&params);
                    if !rate.is_empty() {
                        events(StreamEvent::RateLimit(rate.clone()));
                        completion.rate_limit = Some(rate);
                    }
                }
                continue;
            }
            match method {
                "item/agentMessage/delta" => {
                    let (Some(item), Some(delta)) = (
                        params.get("itemId").and_then(Value::as_str),
                        params.get("delta").and_then(Value::as_str),
                    ) else {
                        return Err(protocol());
                    };
                    let total: usize = self.texts.iter().map(|(_, t)| t.len()).sum();
                    if total + delta.len() > TEXT_LIMIT {
                        return Err(crate::http::too_large());
                    }
                    item_text(&mut self.texts, item)?.push_str(delta);
                    events(StreamEvent::Text(delta.to_owned()));
                }
                "item/completed" => {
                    let item = params.get("item").cloned().unwrap_or(Value::Null);
                    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
                    let status = item
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    match kind {
                        "agentMessage" => {
                            let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
                            let text = item.get("text").and_then(Value::as_str).unwrap_or_default();
                            if text.len() > TEXT_LIMIT {
                                return Err(crate::http::too_large());
                            }
                            *item_text(&mut self.texts, id)? = text.to_owned();
                        }
                        "userMessage" | "reasoning" | "plan" | "dynamicToolCall"
                        | "contextCompaction" | "hookPrompt" => {}
                        "commandExecution" | "fileChange" if status == "declined" => {}
                        _ => return Err(ability_used()),
                    }
                }
                "thread/tokenUsage/updated" => {
                    let last = &params["tokenUsage"]["last"];
                    completion.usage = Usage {
                        input_tokens: last.get("inputTokens").and_then(Value::as_u64),
                        output_tokens: last.get("outputTokens").and_then(Value::as_u64),
                    };
                    events(StreamEvent::Usage(completion.usage));
                }
                "error" => {
                    if params.get("willRetry").and_then(Value::as_bool) != Some(true) {
                        failure = Some(turn_error(&params["error"]));
                    }
                }
                "turn/completed" => {
                    let turn = &params["turn"];
                    if turn.get("id").and_then(Value::as_str) != self.turn.as_deref() {
                        continue;
                    }
                    self.turn = None;
                    return match turn.get("status").and_then(Value::as_str) {
                        Some("completed") => {
                            completion.text = self.text();
                            self.texts.clear();
                            completion.stop = StopReason::EndTurn;
                            Ok(completion)
                        }
                        Some("interrupted") => Err(ProviderError::new(
                            "stopped",
                            "The Codex turn was interrupted.",
                            Delivery::Received,
                        )),
                        _ => Err(failure.unwrap_or_else(|| turn_error(&turn["error"]))),
                    };
                }
                _ => {}
            }
        }
    }
}

fn rate_limit(params: &Value) -> RateLimit {
    let primary = &params["rateLimits"]["primary"];
    RateLimit {
        used_percent: primary
            .get("usedPercent")
            .and_then(Value::as_u64)
            .map(|p| p.min(100) as u8),
        reset: primary
            .get("resetsAt")
            .and_then(Value::as_i64)
            .map(|t| t.to_string()),
        ..RateLimit::default()
    }
}

fn turn_error(error: &Value) -> ProviderError {
    let info = &error["codexErrorInfo"];
    let name = info
        .as_str()
        .or_else(|| {
            info.as_object()
                .and_then(|o| o.keys().next())
                .map(String::as_str)
        })
        .unwrap_or_default();
    let (code, message) = match name {
        "usageLimitExceeded" | "rateLimitExceeded" | "sessionBudgetExceeded" => (
            "rate_limited",
            "Codex reported that a usage or rate limit was reached.",
        ),
        "unauthorized" => ("codex_login_required", "Sign in to the Codex CLI first."),
        "serverOverloaded" => ("overloaded", "The Codex service is temporarily overloaded."),
        "contextWindowExceeded" => (
            "provider_request_too_large",
            "The request exceeds the model context window.",
        ),
        "badRequest" => ("invalid_request", "Codex rejected the request as invalid."),
        _ => ("provider_error", "Codex reported an error during the turn."),
    };
    ProviderError::new(code, message, Delivery::Received)
}

fn single_user(conversation: &Conversation) -> Result<&str, ProviderError> {
    match conversation.messages.as_slice() {
        [Message::User(text)] => Ok(text),
        _ => Err(invalid()),
    }
}

/// Approvals are routed to DataStratum (`approvalsReviewer: "user"`) so no automatic reviewer
/// can approve a command; DataStratum declines every one.
///
/// Render the content DataStratum hands to Codex. For a new session this is the `thread/start`
/// parameters (without the generated private `cwd`) and the `turn/start` input; for a reviewed
/// tool result it is the exact `item/tool/call` response; for a follow-up user message it is the
/// `turn/start` input. Codex adds its own instructions before contacting its model provider.
pub(crate) fn render(
    recipient: &Recipient,
    conversation: &Conversation,
    session: &Session,
) -> Result<String, ProviderError> {
    let status = session.status.lock().unwrap_or_else(|e| e.into_inner());
    let body = if !status.started {
        let text = single_user(conversation)?;
        let tools: Vec<Value> = conversation
            .tools
            .iter()
            .map(|t| json!({"type":"function","name":t.name,"description":t.description,"inputSchema":t.parameters}))
            .collect();
        json!({"thread":{"model":recipient.model(),"sandbox":"read-only","approvalPolicy":"untrusted","approvalsReviewer":"user",
            "ephemeral":true,"developerInstructions":conversation.system,"dynamicTools":tools},
            "turn":{"input":[{"type":"text","text":text}]}})
    } else {
        match conversation.messages.last() {
            Some(Message::ToolResult { call, content })
                if call.id.is_some() && call.id == status.pending =>
            {
                json!({"contentItems":[{"type":"inputText","text":content}],"success":true})
            }
            Some(Message::User(text)) if status.pending.is_none() => {
                json!({"turn":{"input":[{"type":"text","text":text}]}})
            }
            _ => return Err(session_lost()),
        }
    };
    Ok(body.to_string())
}

pub(crate) async fn generate<F, Fut>(
    prepared: &Prepared,
    admit: F,
    events: &mut (dyn FnMut(StreamEvent) + Send),
) -> Result<Completion, ProviderError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = bool>,
{
    let session = &prepared.session.codex;
    let binary = prepared
        .recipient
        .target()
        .binary()
        .ok_or_else(config_error)?;
    let tools: Vec<String> = prepared
        .conversation
        .tools
        .iter()
        .map(|t| t.name.clone())
        .collect();
    let mut guard = session.live.lock().await;
    // Taking the process out of the session means a dropped (cancelled) generation drops it,
    // which stops Codex. It is returned only after a clean tool call or completed turn.
    let mut live = guard.take();
    let body: Value = serde_json::from_str(&prepared.body).map_err(|_| invalid())?;
    let (started, pending) = {
        let s = session.status.lock().unwrap_or_else(|e| e.into_inner());
        (s.started, s.pending.clone())
    };
    let deadline = Instant::now() + TURN_TIMEOUT;
    let mut live = match (started, live.take()) {
        (false, _) => {
            let mut live = Live::start(binary, session.shell_for_denial_test).await?;
            let account = live
                .request("account/read", json!({}), Instant::now() + START_TIMEOUT)
                .await
                .map_err(|e| e.with_delivery(Delivery::Unsent))?;
            if account.get("requiresOpenaiAuth").and_then(Value::as_bool) == Some(true)
                && account.get("account").is_none_or(Value::is_null)
            {
                return Err(login_required());
            }
            if !admit().await {
                return Err(context_changed());
            }
            let mut params = body["thread"].clone();
            params["cwd"] = json!(live.directory);
            session
                .status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .started = true;
            let thread = live
                .request("thread/start", params, deadline)
                .await
                .map_err(|e| e.with_delivery(Delivery::Unconfirmed))?;
            let thread = thread["thread"]["id"]
                .as_str()
                .ok_or_else(protocol)?
                .to_owned();
            live.thread = Some(thread.clone());
            start_turn(&mut live, &thread, body["turn"].clone(), deadline).await?;
            live
        }
        (true, Some(mut live)) => {
            if !admit().await {
                *guard = Some(live);
                return Err(context_changed());
            }
            if pending.is_some() {
                let id = live.pending.take().ok_or_else(session_lost)?;
                // The reviewed body is written verbatim as the result.
                let line = format!("{{\"id\":{id},\"result\":{}}}", prepared.body);
                live.write(&line).await?;
                session
                    .status
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending = None;
            } else {
                let thread = live.thread.clone().ok_or_else(session_lost)?;
                start_turn(&mut live, &thread, body["turn"].clone(), deadline).await?;
            }
            live
        }
        (true, None) => return Err(session_lost()),
    };
    let completion = live.pump(&tools, events, deadline).await?;
    session
        .status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pending = completion.calls.first().and_then(|c| c.id.clone());
    *guard = Some(live);
    Ok(completion)
}

/// The text of one agent-message item. The number of items and the length of their IDs are
/// bounded, so a child cannot grow memory with empty deltas under fresh IDs.
fn item_text<'a>(
    texts: &'a mut Vec<(String, String)>,
    id: &str,
) -> Result<&'a mut String, ProviderError> {
    if id.len() > ITEM_ID_LIMIT {
        return Err(protocol());
    }
    let index = match texts.iter().position(|(i, _)| i == id) {
        Some(index) => index,
        None if texts.len() < TEXT_ITEMS => {
            texts.push((id.to_owned(), String::new()));
            texts.len() - 1
        }
        None => return Err(protocol()),
    };
    Ok(&mut texts[index].1)
}

fn backlog_exceeded() -> ProviderError {
    ProviderError::new(
        "codex_backlog_exceeded",
        "Codex sent more unrequested messages than DataStratum holds. The Codex session was closed.",
        Delivery::Unconfirmed,
    )
}

fn context_changed() -> ProviderError {
    ProviderError::new(
        "context_changed",
        "The source or approval changed before dispatch.",
        Delivery::Unsent,
    )
}

async fn start_turn(
    live: &mut Live,
    thread: &str,
    turn: Value,
    deadline: Instant,
) -> Result<(), ProviderError> {
    let mut params = turn;
    params["threadId"] = json!(thread);
    let response = live
        .request("turn/start", params, deadline)
        .await
        .map_err(|e| e.with_delivery(Delivery::Unconfirmed))?;
    live.turn = Some(
        response["turn"]["id"]
            .as_str()
            .ok_or_else(protocol)?
            .to_owned(),
    );
    Ok(())
}

/// List models through the user's Codex installation. Codex reads its own login; only
/// `initialize` and `model/list` are sent.
pub(crate) async fn list_models(binary: &Path) -> Result<Vec<ModelDescriptor>, ProviderError> {
    let mut live = Live::start(binary, false).await?;
    let deadline = Instant::now() + START_TIMEOUT;
    let mut models = vec![];
    let mut cursor: Option<String> = None;
    for _ in 0..10 {
        let page = live
            .request("model/list", json!({"limit":100,"cursor":cursor}), deadline)
            .await
            .map_err(|e| e.with_delivery(Delivery::Unsent))?;
        for model in page["data"].as_array().ok_or_else(protocol)? {
            if model.get("hidden").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(id) = model
                .get("model")
                .or(model.get("id"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            models.push(ModelDescriptor {
                id: id.to_owned(),
                display_name: model
                    .get("displayName")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                default: model.get("isDefault").and_then(Value::as_bool) == Some(true),
            });
        }
        cursor = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_message_items_are_bounded_in_number_and_id_length() {
        let mut texts = vec![];
        item_text(&mut texts, "item-0").unwrap().push_str("Hello");
        item_text(&mut texts, "item-0").unwrap().push_str(", world");
        assert_eq!(texts, [("item-0".to_owned(), "Hello, world".to_owned())]);
        for i in 1..TEXT_ITEMS {
            item_text(&mut texts, &format!("item-{i}")).unwrap();
        }
        assert_eq!(texts.len(), TEXT_ITEMS);
        // Existing items still accept text; a new one fails the exchange closed.
        item_text(&mut texts, "item-1").unwrap().push('.');
        assert_eq!(
            item_text(&mut texts, "item-fresh").unwrap_err().code(),
            protocol().code()
        );
        assert_eq!(texts.len(), TEXT_ITEMS);
        let long = "x".repeat(ITEM_ID_LIMIT + 1);
        assert_eq!(
            item_text(&mut vec![], &long).unwrap_err().code(),
            protocol().code()
        );
        item_text(&mut vec![], &long[1..]).unwrap();
    }

    /// The command-line splitting rules of the Microsoft C runtime (2008 and later), which Rust's
    /// `std::env::args` follows on Windows, for everything after the program name.
    fn split_windows(line: &str) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        let (mut arguments, mut i) = (vec![], 0);
        loop {
            while i < chars.len() && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
            if i == chars.len() {
                return arguments;
            }
            let (mut argument, mut quoted) = (String::new(), false);
            while i < chars.len() {
                match chars[i] {
                    '\\' => {
                        let run = chars[i..].iter().take_while(|c| **c == '\\').count();
                        i += run;
                        if chars.get(i) == Some(&'"') {
                            argument.extend(std::iter::repeat_n('\\', run / 2));
                            if run % 2 == 1 {
                                argument.push('"');
                                i += 1;
                            }
                        } else {
                            argument.extend(std::iter::repeat_n('\\', run));
                        }
                    }
                    '"' if quoted && chars.get(i + 1) == Some(&'"') => {
                        argument.push('"');
                        i += 2;
                    }
                    '"' => {
                        quoted = !quoted;
                        i += 1;
                    }
                    ' ' | '\t' if !quoted => break,
                    c => {
                        argument.push(c);
                        i += 1;
                    }
                }
            }
            arguments.push(argument);
        }
    }

    #[test]
    fn windows_command_lines_split_back_into_the_same_arguments() {
        let hostile = [
            "",
            "plain",
            "two words",
            "tab\there",
            "new\nline",
            "\"",
            "\"\"",
            "a\"b",
            "a\\\"b",
            "a\\\\\"b",
            "trailing\\",
            "trailing space\\",
            "trailing spaces\\\\",
            "\\\\server\\share\\codex.exe",
            "C:\\Program Files\\codex",
            "web_search=\"disabled\"",
            "%PATH% & calc.exe | more ^ <in >out",
            "\" & calc.exe & \"",
            "ünïcödé ✓",
        ];
        for argument in hostile {
            let arguments = vec![argument.to_owned(), "after".to_owned()];
            let line = windows_command_line(&arguments).unwrap();
            assert_eq!(split_windows(&line), arguments, "{line}");
        }
        let all: Vec<String> = hostile.map(String::from).into();
        assert_eq!(split_windows(&windows_command_line(&all).unwrap()), all);
        assert_eq!(windows_command_line(&["a\0b".into()]), None);
        // The real arguments: unquoted words except the config value with its own quotes.
        for shell in [false, true] {
            let arguments = arguments(shell);
            let line = windows_command_line(&arguments).unwrap();
            assert_eq!(split_windows(&line), arguments);
            assert!(line.starts_with("app-server --listen stdio:// --disable "));
            assert!(line.contains(r#" -c "web_search=\"disabled\"" "#));
        }
    }

    #[tokio::test]
    async fn only_exe_files_are_started_on_windows() {
        for name in [
            "codex.exe",
            "codex.EXE",
            "codex.exe.",
            "codex.exe ",
            "codex.exe. .",
            "C:\\x\\codex.exe",
        ] {
            assert!(windows_executable(Path::new(name)), "{name}");
        }
        for name in [
            "codex.cmd",
            "codex.CMD",
            "codex.bat",
            "codex.cmd.",
            "codex.cmd ",
            "codex.bat. .",
            "codex.com",
            "codex.ps1",
            "codex",
            ".exe",
            "codex.exe:stream",
            "codex.exe.cmd",
        ] {
            assert!(!windows_executable(Path::new(name)), "{name}");
            #[cfg(windows)]
            assert_eq!(
                Live::start(&std::env::temp_dir().join(name), false)
                    .await
                    .err()
                    .unwrap()
                    .code(),
                config_error().code()
            );
        }
    }

    #[test]
    fn user_agent_versions_gate_the_protocol() {
        assert_eq!(
            version("datastratum/0.159.2 (Mac OS 27.2.1; arm64) unknown (datastratum; 0.1.0)"),
            Some((0, 159, 2))
        );
        assert!(version("datastratum/0.158.9 (x)").is_some_and(|v| v < MINIMUM));
        assert_eq!(version("no version"), None);
    }

    /// Process tests run one at a time: the exit test stops every Codex group in this process.
    #[cfg(unix)]
    static PROCESSES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[cfg(unix)]
    struct Scratch(PathBuf);
    #[cfg(unix)]
    impl Scratch {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    #[cfg(unix)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A scripted stand-in for `codex app-server`. It answers `initialize`, then runs `on_account`
    /// when `account/read` arrives.
    #[cfg(unix)]
    fn fake_codex(directory: &Path, on_account: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join("codex");
        let script = format!(
            "#!/bin/sh\nwhile read -r line; do case \"$line\" in\n\
             *'\"initialize\"'*) printf '%s\\n' '{{\"id\":1,\"result\":{{\"userAgent\":\"codex/0.159.2\"}}}}' ;;\n\
             *'\"account/read\"'*) {on_account} ;;\nesac; done\n"
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unrequested_messages_are_bounded_by_bytes() {
        let _serial = PROCESSES.lock().await;
        let directory = Scratch(private_directory().unwrap());
        // Ten 512 KiB notifications: well under the message count, over the byte budget.
        let flood = "pad=$(head -c 524288 /dev/zero | tr '\\0' a); i=0; \
                     while [ $i -lt 10 ]; do printf '{\"method\":\"x\",\"params\":{\"p\":\"%s\"}}\\n' \"$pad\"; i=$((i+1)); done";
        let binary = fake_codex(directory.path(), flood);
        let mut live = Live::start(&binary, false).await.unwrap();
        let error = live
            .request("account/read", json!({}), Instant::now() + START_TIMEOUT)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "codex_backlog_exceeded");
        assert!(live.backlog_bytes <= BACKLOG_LIMIT);
    }

    #[cfg(unix)]
    fn running(pid: i32) -> bool {
        // A killed process whose parent has gone waits as a zombie until PID 1 reaps it, which
        // a container's PID 1 may never do. A zombie runs nothing.
        #[cfg(target_os = "linux")]
        if std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|s| s.rsplit_once(") ").map(|(_, rest)| rest.starts_with('Z')))
            .unwrap_or(false)
        {
            return false;
        }
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[cfg(unix)]
    async fn gone(pid: i32) -> bool {
        for _ in 0..100 {
            if !running(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    /// Start a fake Codex that leaves a grandchild running and reports its PID.
    #[cfg(unix)]
    async fn with_grandchild(directory: &Path) -> (Live, i32) {
        let marker = directory.join("grandchild");
        let binary = fake_codex(
            directory,
            &format!(
                "sleep 300 & echo $! > '{}'; printf '%s\\n' '{{\"id\":2,\"result\":{{}}}}'",
                marker.display()
            ),
        );
        let mut live = Live::start(&binary, false).await.unwrap();
        live.request("account/read", json!({}), Instant::now() + START_TIMEOUT)
            .await
            .unwrap();
        let pid = std::fs::read_to_string(&marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(running(pid));
        (live, pid)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_a_session_stops_everything_codex_started() {
        let _serial = PROCESSES.lock().await;
        let directory = Scratch(private_directory().unwrap());
        let (live, pid) = with_grandchild(directory.path()).await;
        let group = live.group.id().unwrap();
        let workdir = live.directory.clone();
        drop(live);
        assert!(
            gone(pid).await,
            "a process Codex started outlived the session"
        );
        assert!(gone(group).await);
        assert!(!workdir.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn application_exit_stops_every_codex_process_group() {
        let _serial = PROCESSES.lock().await;
        let directory = Scratch(private_directory().unwrap());
        let (live, pid) = with_grandchild(directory.path()).await;
        let _reopen = Reopen;
        terminate_codex_processes();
        assert!(
            gone(pid).await,
            "a process Codex started outlived application exit"
        );
        assert_eq!(live.group.id(), None);
        drop(live);
    }

    /// Tests: reopen the process groups after a test that ended them, even if it fails.
    #[cfg(unix)]
    struct Reopen;
    #[cfg(unix)]
    impl Drop for Reopen {
        fn drop(&mut self) {
            group::reopen();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_codex_started_after_application_exit_is_ended_not_adopted() {
        let _serial = PROCESSES.lock().await;
        let _reopen = Reopen;
        let directory = Scratch(private_directory().unwrap());
        let marker = directory.path().join("started");
        let binary = fake_codex(directory.path(), "");
        // The stand-in records its PID before it reads anything.
        let script = std::fs::read_to_string(&binary).unwrap().replacen(
            "#!/bin/sh\n",
            &format!("#!/bin/sh\necho $$ > '{}'\n", marker.display()),
            1,
        );
        std::fs::write(&binary, script).unwrap();
        terminate_codex_processes();
        let Err(error) = Live::start(&binary, false).await else {
            panic!("a Codex started after the exit was adopted");
        };
        assert_eq!(error.code(), unavailable().code());
        if let Ok(pid) = std::fs::read_to_string(&marker) {
            let pid: i32 = pid.trim().parse().unwrap();
            assert!(
                gone(pid).await,
                "a Codex started after the exit kept running"
            );
        }
    }
}
