use super::stream::{Decoder, Item, Meter};
use super::*;
use crate::ssh::Route;
use bytes::Bytes;
use futures_util::SinkExt;
use std::sync::Arc;
use std::{
    fs::File,
    io::{Read, Seek, Write},
    process::{Command, Stdio},
    time::Instant,
};
use tempfile::NamedTempFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Space that must stay free in the archive folder while pg_dump writes, and in
/// the private temporary folder beyond a restore's copy of the archive.
const RESERVE: u64 = 1024 * 1024 * 1024;
/// How often a copy checks the free space while it writes.
const SPACE_CHECK: u64 = 64 * 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Utilities {
    pub dump: PathBuf,
    pub restore: PathBuf,
    pub version: String,
    pub major: u32,
}
pub struct Access<'a> {
    pub host: &'a str,
    pub hostaddr: Option<&'a str>,
    pub port: u16,
    pub database: &'a str,
    pub user: &'a str,
    pub password: &'a [u8],
    pub ca_pem: Option<&'a [u8]>,
}
fn io(_: std::io::Error) -> Error {
    Error::new(
        "The selected archive, private working file or native PostgreSQL utility could not be accessed.",
    )
}
fn command(path: &Path) -> Command {
    let mut c = Command::new(path);
    c.env_clear()
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    for key in ["SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            c.env(key, value);
        }
    }
    c
}
fn executable(dir: &Path, name: &str) -> Option<PathBuf> {
    let p = dir
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
        .canonicalize()
        .ok()?;
    (p.is_file() && p.file_stem()?.to_str()? == name).then_some(p)
}
fn version(path: &Path, name: &str, major: u32) -> Option<String> {
    let mut child = command(path)
        .arg("--version")
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        if let Some(status) = child.try_wait().ok()? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    if !status.success() {
        return None;
    }
    let mut s = String::new();
    child
        .stdout
        .take()?
        .take(1024)
        .read_to_string(&mut s)
        .ok()?;
    let number = s
        .strip_prefix(&format!("{name} (PostgreSQL) "))?
        .split_whitespace()
        .next()?;
    if number.split('.').next()?.parse::<u32>().ok()? != major
        || !number.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    Some(number.to_owned())
}
pub fn discover(major: u32) -> Result<Utilities> {
    let mut dirs = vec![];
    if let Some(d) = std::env::var_os("DATASTRATUM_POSTGRES_BIN") {
        dirs.push(PathBuf::from(d))
    }
    #[cfg(unix)]
    for dir in [
        format!("/usr/lib/postgresql/{major}/bin"),
        format!("/opt/homebrew/opt/postgresql@{major}/bin"),
        format!("/usr/local/opt/postgresql@{major}/bin"),
        format!("/Applications/Postgres.app/Contents/Versions/{major}/bin"),
        "/opt/homebrew/opt/libpq/bin".into(),
        "/usr/local/opt/libpq/bin".into(),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
    ] {
        dirs.push(PathBuf::from(dir))
    }
    #[cfg(windows)]
    if let Some(dir) = std::env::var_os("ProgramFiles") {
        dirs.push(
            PathBuf::from(dir)
                .join("PostgreSQL")
                .join(major.to_string())
                .join("bin"),
        )
    }
    for dir in dirs.into_iter().filter(|d| d.is_absolute()) {
        let (Some(dump), Some(restore)) =
            (executable(&dir, "pg_dump"), executable(&dir, "pg_restore"))
        else {
            continue;
        };
        if let (Some(a), Some(b)) = (
            version(&dump, "pg_dump", major),
            version(&restore, "pg_restore", major),
        ) && a == b
        {
            return Ok(Utilities {
                dump,
                restore,
                version: a,
                major,
            });
        }
    }
    Err(Error::new(&format!(
        "Install matching pg_dump and pg_restore for PostgreSQL {major}. The native DATASTRATUM_POSTGRES_BIN setting accepts an absolute installation directory."
    )))
}
async fn check_tools(tools: &Utilities) -> Result<()> {
    let major = tools.major;
    if tokio::task::spawn_blocking(move || discover(major))
        .await
        .map_err(|_| Error::new("Utility discovery stopped."))??
        != *tools
    {
        return Err(Error::new(
            "The reviewed PostgreSQL utilities changed. Check the installation again.",
        ));
    }
    Ok(())
}
fn safe_path(p: &Path) -> Result<()> {
    if !p.is_absolute() || p.file_name().is_none() {
        return Err(Error::new("Choose an absolute local archive filename."));
    }
    Ok(())
}
/// Free bytes for an unprivileged user in the file system holding `dir`, where the
/// platform reports it.
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0)
        .then(|| (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}
#[cfg(not(unix))]
fn free_space(_: &Path) -> Option<u64> {
    None
}
fn ensure_space(dir: &Path, need: u64, what: &str) -> Result<()> {
    match free_space(dir) {
        Some(free) if free < need => Err(Error::new(&format!(
            "{what} needs {} free and {} is free. Free some space, then try again.",
            mebibytes(need),
            mebibytes(free)
        ))),
        _ => Ok(()),
    }
}
/// Copies and fingerprints a stream. `limit` bounds only listings; archives and
/// decoded SQL have no size limit. With `space`, the folder must keep `RESERVE` free.
async fn copy_metered<R: tokio::io::AsyncRead + Unpin, W: tokio::io::AsyncWrite + Unpin>(
    r: &mut R,
    w: &mut W,
    limit: Option<u64>,
    meter: &mut Meter<'_>,
    space: Option<&Path>,
) -> Result<(u64, String)> {
    let mut buf = vec![0; 64 * 1024];
    let mut hash = Sha256::new();
    let mut n = 0;
    let mut checked = 0;
    loop {
        let size = meter.read(r, &mut buf).await?;
        if size == 0 {
            break;
        }
        n += size as u64;
        if limit.is_some_and(|limit| n > limit) {
            return Err(Error::new(
                "The utility output exceeds the supported byte limit.",
            ));
        }
        if let Some(dir) = space
            && n - checked >= SPACE_CHECK
        {
            checked = n;
            ensure_space(dir, RESERVE, "The archive folder")?;
        }
        hash.update(&buf[..size]);
        w.write_all(&buf[..size]).await.map_err(io)?;
    }
    w.flush().await.map_err(io)?;
    Ok((n, format!("{:x}", hash.finalize())))
}
async fn reader(archive: &Archive) -> Result<tokio::fs::File> {
    safe_path(&archive.path)?;
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    let f = options.open(&archive.path).await.map_err(io)?;
    let meta = f.metadata().await.map_err(io)?;
    if !meta.is_file() || meta.len() != archive.bytes {
        return Err(Error::new(
            "The archive changed or is no longer a regular file.",
        ));
    }
    Ok(f)
}
async fn checked_copy<W: tokio::io::AsyncWrite + Unpin>(
    archive: &Archive,
    sink: &mut W,
    meter: &mut Meter<'_>,
) -> Result<()> {
    let (bytes, digest) = copy_metered(
        &mut reader(archive).await?,
        sink,
        Some(archive.bytes),
        meter,
        None,
    )
    .await?;
    if bytes != archive.bytes || digest != archive.sha256 {
        return Err(Error::new("The archive fingerprint changed since backup."));
    }
    Ok(())
}
pub(super) async fn check_bytes(archive: &Archive) -> Result<()> {
    let stop = AtomicBool::new(false);
    let mut meter = Meter::new(Step::Copying, &stop, &no_progress);
    checked_copy(archive, &mut tokio::io::sink(), &mut meter).await
}

fn passline(password: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if password.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
        return Err(Error::new(
            "This password cannot be represented in the native utility's passfile.",
        ));
    }
    let mut data = Zeroizing::new(b"*:*:*:*:".to_vec());
    for &b in password {
        if matches!(b, b':' | b'\\') {
            data.push(b'\\')
        }
        data.push(b)
    }
    data.push(b'\n');
    Ok(data)
}
fn private_scratch() -> Result<File> {
    let f = tempfile::tempfile().map_err(io)?;
    // Linux may create the anonymous O_TMPFILE with permissions derived from the
    // process umask. Set the mode before copying any credential or archive bytes.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(io)?;
    }
    Ok(f)
}

// Unix passes an unlinked, mode-0600 regular file through the child descriptor
// table. Even a process crash cannot leave a named password file on disk.
#[cfg(unix)]
fn attach(c: &mut Command, key: &str, data: &[u8]) -> Result<File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let mut f = private_scratch()?;
    f.write_all(data).map_err(io)?;
    f.rewind().map_err(io)?;
    let fd = f.as_raw_fd();
    unsafe {
        c.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    c.env(key, format!("/dev/fd/{fd}"));
    Ok(f)
}
#[cfg(windows)]
fn attach(c: &mut Command, key: &str, data: &[u8]) -> Result<NamedTempFile> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use datastratum_workspace::windows_acl;
    // libpq's password reader shares DELETE, so the OS can clean up on a crash.
    // OpenSSL's CA reader uses ordinary CRT sharing and requires a handle
    // without DELETE access. NamedTempFile removes that file on normal exit.
    let passfile = match key {
        "PGPASSFILE" => true,
        "PGSSLROOTCERT" => false,
        _ => return Err(Error::new("Unsupported PostgreSQL utility input.")),
    };
    let dir = std::env::temp_dir().canonicalize().map_err(io)?;
    windows_acl::check(&dir, true)
        .map_err(|_| Error::new("Use a private temporary directory for PostgreSQL credentials."))?;
    let mut f = tempfile::Builder::new()
        .make_in(&dir, |path| {
            windows_acl::create_private_file(path, passfile)
        })
        .map_err(io)?;
    if passfile {
        f.write_all(data).map_err(io)?;
    } else {
        // The environment launcher may supply a mixed PEM. Only public X.509
        // certificates may be present in a CA file left after a process crash.
        let invalid_ca = || Error::new("The PostgreSQL utility requires PEM root certificates.");
        // The Schannel stack parser expects valid UTF-8 PEM text.
        std::str::from_utf8(data).map_err(|_| invalid_ca())?;
        let certs = native_tls::Certificate::stack_from_pem(data).map_err(|_| invalid_ca())?;
        if certs.is_empty() {
            return Err(invalid_ca());
        }
        for cert in certs {
            let der = cert.to_der().map_err(|_| invalid_ca())?;
            f.write_all(b"-----BEGIN CERTIFICATE-----\n").map_err(io)?;
            for line in STANDARD.encode(der).as_bytes().chunks(64) {
                f.write_all(line).map_err(io)?;
                f.write_all(b"\n").map_err(io)?;
            }
            f.write_all(b"-----END CERTIFICATE-----\n").map_err(io)?;
        }
    }
    f.flush().map_err(io)?;
    c.env(key, f.path());
    Ok(f)
}
const OPTIONS: &[&str] = &[
    "--no-owner",
    "--no-privileges",
    "--no-tablespaces",
    "--no-publications",
    "--no-subscriptions",
];
fn connection(c: &mut Command, a: &Access<'_>, tls: bool) -> Result<()> {
    if [a.host, a.database, a.user]
        .iter()
        .any(|v| v.is_empty() || v.contains('\0'))
        || a.host.contains([',', '/', '\\'])
        || a.hostaddr
            .is_some_and(|ip| ip.parse::<std::net::IpAddr>().is_err())
    {
        return Err(Error::new(
            "The utility needs a single explicit database endpoint.",
        ));
    }
    c.env("PGHOST", a.host)
        .env("PGPORT", a.port.to_string())
        .env("PGUSER", a.user)
        .env("PGDATABASE", a.database)
        .env("PGSSLMODE", if tls { "verify-full" } else { "disable" })
        .env("PGSSLNEGOTIATION", "postgres")
        .env("PGGSSENCMODE", "disable")
        .env("PGCONNECT_TIMEOUT", "8")
        .env("PGCLIENTENCODING", "UTF8")
        .env(
            "PGOPTIONS",
            // One table's COPY is one statement, so pg_dump has no statement
            // time limit. The operator stops a backup instead. Standard strings
            // make pg_dump write `SET standard_conforming_strings = on`, the only
            // value a restore admits (ADR-016 revision 2).
            "-c default_transaction_read_only=on -c statement_timeout=0 -c standard_conforming_strings=on",
        );
    if let Some(ip) = a.hostaddr {
        c.env("PGHOSTADDR", ip);
    }
    Ok(())
}
// libpq opens its own TCP socket. Keep its original TLS hostname and verify-full
// handshake, and admit exactly the connecting socket of our live utility process.
// The listener is dropped before opening the bastion channel.
struct UtilityForward {
    listener: TcpListener,
    route: Arc<dyn Route>,
}
impl UtilityForward {
    async fn relay(self, pid: u32) -> Result<()> {
        let server = self.listener.local_addr().map_err(io)?;
        let (mut socket, mut channel) = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let (mut socket, client) = self.listener.accept().await.map_err(io)?;
                if client.ip() != std::net::Ipv4Addr::LOCALHOST {
                    continue;
                }
                let route = self.route.clone();
                let owns = tokio::task::spawn_blocking(move || {
                    route.owns_utility_socket(pid, client.port(), server.port())
                })
                .await
                .map_err(|_| Error::new("The backup utility socket could not be authenticated."))?;
                if !owns { continue; }
                // libpq waits for the server's response to this exact request.
                // Reject closed or preloaded connections even if the kernel has
                // already recycled their tuple for a new socket in the child.
                const SSL_REQUEST: [u8; 8] = [0, 0, 0, 8, 4, 210, 22, 47];
                let mut request = [0; 8];
                if socket.read_exact(&mut request).await.is_err() || request != SSL_REQUEST
                    || !matches!(socket.try_read(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock) {
                    continue;
                }
                drop(self.listener);
                let mut channel = self.route.open().map_err(io)?;
                channel.io.write_all(&request).await.map_err(io)?;
                return Ok::<_, Error>((socket, channel));
            }
        })
        .await
        .map_err(|_| Error::new("The private backup utility connection timed out."))??;
        tokio::io::copy_bidirectional(&mut socket, &mut channel.io)
            .await
            .map_err(io)?;
        Ok(())
    }
}
async fn run<W: tokio::io::AsyncWrite + Unpin>(
    c: Command,
    w: &mut W,
    limit: Option<u64>,
    meter: &mut Meter<'_>,
    name: &str,
    forward: Option<UtilityForward>,
    space: Option<&Path>,
) -> Result<(u64, String)> {
    let stop = meter.stop;
    check_stop(stop)?;
    let mut cmd = tokio::process::Command::from(c);
    cmd.kill_on_drop(true).stdout(Stdio::piped());
    let mut child = cmd.spawn().map_err(io)?;
    let pid = child
        .id()
        .ok_or_else(|| Error::new("The native utility process is unavailable."))?;
    let mut stdout = child.stdout.take().expect("piped output");
    let relay = async {
        if let Some(forward) = forward {
            forward.relay(pid).await?;
        }
        // A clean SSH EOF still requires the utility's exit status and full output.
        std::future::pending::<Result<(u64, String)>>().await
    };
    let r = tokio::select! {
        biased;
        _=stopped(stop)=>Err(Error::new("The local PostgreSQL utility was stopped.")),
        failure=relay=>failure,
        res=async{
            let result=copy_metered(&mut stdout,w,limit,meter,space).await?;
            let status=child.wait().await.map_err(io)?;
            if !status.success(){
                let mut e=Error::new(&format!("{name} could not complete the operation. Check access, utility compatibility and archive integrity."));
                e.exit_code=status.code();return Err(e)
            }
            Ok(result)
        }=>res,
    };
    if r.is_err() {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    r
}
#[allow(clippy::too_many_arguments)]
pub(super) async fn create(
    observer: &Client,
    path: &Path,
    snapshot: &str,
    tools: &Utilities,
    access: &Access<'_>,
    stop: &AtomicBool,
    report: &(dyn Fn(&Progress) + Send + Sync),
    stall: Option<Duration>,
    transport: crate::Transport,
) -> Result<(u64, String)> {
    check_tools(tools).await?;
    safe_path(path)?;
    if path.symlink_metadata().is_ok() {
        return Err(Error::new("A file already exists at this archive path."));
    }
    let parent = path
        .parent()
        .ok_or_else(|| Error::new("Choose a folder for the archive."))?;
    ensure_space(parent, RESERVE, "The archive folder")?;
    #[cfg(unix)]
    let mut file = NamedTempFile::new_in(parent).map_err(io)?;
    #[cfg(windows)]
    let mut file = tempfile::Builder::new()
        .make_in(parent, |path| {
            datastratum_workspace::windows_acl::create_private_file(path, false)
        })
        .map_err(io)?;
    let mut c = command(&tools.dump);
    let (tls, route) = match transport {
        crate::Transport::Verified(_) => (true, None),
        crate::Transport::Ssh(_, _, route) => (true, Some(route)),
        crate::Transport::Plain(_) => (false, None),
        crate::Transport::PlainSsh(route) => (false, Some(route)),
    };
    connection(&mut c, access, tls)?;
    let forward = if let Some(route) = route {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(io)?;
        c.env("PGHOSTADDR", "127.0.0.1").env(
            "PGPORT",
            listener.local_addr().map_err(io)?.port().to_string(),
        );
        Some(UtilityForward { listener, route })
    } else {
        None
    };
    let tag = format!("ds_backup_{}", Uuid::new_v4().simple());
    c.env("PGAPPNAME", &tag);
    let _pass = attach(&mut c, "PGPASSFILE", &passline(access.password)?)?;
    let _ca = if !tls {
        None
    } else if let Some(ca) = access.ca_pem {
        Some(attach(&mut c, "PGSSLROOTCERT", ca)?)
    } else {
        c.env("PGSSLROOTCERT", "system");
        None
    };
    c.args(OPTIONS).args([
        // Table data stays in COPY blocks, which restore passes on as data.
        "--format=custom",
        "--no-password",
        "--lock-wait-timeout=5s",
        "--snapshot",
        snapshot,
    ]);
    let mut out = tokio::fs::File::from_std(file.as_file().try_clone().map_err(io)?);
    // Observe the unique utility on the same pinned source before publishing.
    let reader_seen = async {
        loop {
            observer
                .batch_execute("SELECT pg_stat_clear_snapshot()")
                .await?;
            if observer.query_one("SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database() AND usename=current_user AND application_name=$1)", &[&tag]).await?.get::<_,bool>(0) {return Ok::<(),Error>(())}
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    let mut meter = Meter::new(Step::Dumping, stop, report).stall_after(stall);
    let result = {
        let job = run(
            c,
            &mut out,
            None,
            &mut meter,
            "pg_dump",
            forward,
            Some(parent),
        );
        tokio::pin!(job);
        tokio::select! {
            seen=reader_seen=>{seen?;job.await?}
            r=&mut job=>{r?;return Err(Error::new("The backup utility could not be observed on the reviewed source database."))}
        }
    };
    drop(meter);
    out.sync_all().await.map_err(io)?;
    drop(out);
    file.rewind().map_err(io)?;
    // An archive offered by the desktop must pass the identical admission that
    // will be used on restore: the SQL envelope and every statement.
    check_decoded(file.as_file(), tools, stop, report).await?;
    check_stop(stop)?;
    file.persist_noclobber(path).map_err(|_| {
        Error::new("The checked archive could not be published at an unused filename.")
    })?;
    Ok(result)
}
/// Copies the archive into an unlinked private file and checks its fingerprint.
/// Every later pass reads this copy, never the archive path.
pub(super) async fn checked_scratch(
    archive: &Archive,
    stop: &AtomicBool,
    report: &(dyn Fn(&Progress) + Send + Sync),
) -> Result<File> {
    ensure_space(
        &std::env::temp_dir(),
        archive.bytes.saturating_add(RESERVE),
        "A private copy of the archive",
    )?;
    let mut f = private_scratch()?;
    let mut output = tokio::fs::File::from_std(f.try_clone().map_err(io)?);
    let mut meter = Meter::new(Step::Copying, stop, report);
    checked_copy(archive, &mut output, &mut meter).await?;
    drop(output);
    f.rewind().map_err(io)?;
    Ok(f)
}

/// Verify the bytes and list the custom archive with a matching local pg_restore.
pub async fn verify_archive_toc(
    archive: &Archive,
    tools: &Utilities,
    stop: &AtomicBool,
) -> Result<()> {
    check_tools(tools).await?;
    let input = checked_scratch(archive, stop, &no_progress).await?;
    let mut cmd = command(&tools.restore);
    cmd.args(["--format=custom", "--list"])
        .stdin(Stdio::from(input));
    let mut meter = Meter::new(Step::Checking, stop, &no_progress);
    let (bytes, _) = run(
        cmd,
        &mut tokio::io::sink(),
        Some(16 * 1024 * 1024),
        &mut meter,
        "pg_restore",
        None,
        None,
    )
    .await?;
    if bytes == 0 {
        return Err(Error::new("pg_restore returned an empty archive listing."));
    }
    Ok(())
}

/// pg_restore decoding a private copy of the archive, read one item at a time.
/// No network or credentials are given to it. The per-run key lets the reader
/// recognize the decoder's own `\restrict` wrapper.
struct Decoding<'a> {
    child: tokio::process::Child,
    decoder: Decoder<'a, tokio::process::ChildStdout>,
}
impl<'a> Decoding<'a> {
    fn start(f: &File, tools: &Utilities, meter: Meter<'a>) -> Result<Self> {
        let mut input = f.try_clone().map_err(io)?;
        input.rewind().map_err(io)?;
        let token = Uuid::new_v4().simple().to_string();
        let mut c = command(&tools.restore);
        c.args(OPTIONS)
            .args(["--format=custom", "--file=-", "--restrict-key", &token])
            .stdin(Stdio::from(input))
            .stdout(Stdio::piped());
        let mut cmd = tokio::process::Command::from(c);
        cmd.kill_on_drop(true);
        let mut child = cmd.spawn().map_err(io)?;
        let stdout = child.stdout.take().expect("piped output");
        Ok(Self {
            child,
            decoder: Decoder::new(stdout, &token, meter),
        })
    }
    fn failed(code: Option<i32>) -> Error {
        let mut e = Error::new(
            "pg_restore could not complete the operation. Check access, utility compatibility and archive integrity.",
        );
        e.exit_code = code;
        e
    }
    async fn next(&mut self) -> Result<Item> {
        match self.decoder.next().await {
            Ok(Item::End) => {
                let status = self.child.wait().await.map_err(io)?;
                if !status.success() {
                    return Err(Self::failed(status.code()));
                }
                Ok(Item::End)
            }
            Ok(item) => Ok(item),
            Err(e) => {
                // Output that ends early usually means the decoder failed: report its status.
                match tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await {
                    Ok(Ok(status)) if !status.success() => Err(Self::failed(status.code())),
                    _ => Err(e),
                }
            }
        }
    }
}

/// Decodes the private copy and checks every statement and the wrapper, without
/// applying anything.
pub(super) async fn check_decoded(
    f: &File,
    tools: &Utilities,
    stop: &AtomicBool,
    report: &(dyn Fn(&Progress) + Send + Sync),
) -> Result<()> {
    check_tools(tools).await?;
    let mut decoding = Decoding::start(f, tools, Meter::new(Step::Checking, stop, report))?;
    while decoding.next().await? != Item::End {}
    Ok(())
}

/// Decodes the private copy again and applies it in the caller's transaction:
/// each statement with the simple query protocol, each COPY block through the
/// COPY protocol. Every statement passes the same check again first.
pub(super) async fn apply_decoded(
    c: &Client,
    f: &File,
    tools: &Utilities,
    stop: &AtomicBool,
    report: &(dyn Fn(&Progress) + Send + Sync),
) -> Result<()> {
    check_tools(tools).await?;
    let mut decoding = Decoding::start(f, tools, Meter::new(Step::Applying, stop, report))?;
    apply_items(c, &mut decoding).await
}

/// A source of admitted items: pg_restore's output, or text in a test.
pub(super) trait Items {
    async fn next(&mut self) -> Result<Item>;
    /// Reports a statement running on the server, or with None that it finished.
    fn server(&mut self, waited: Option<Duration>);
}
impl Items for Decoding<'_> {
    async fn next(&mut self) -> Result<Item> {
        Decoding::next(self).await
    }
    fn server(&mut self, waited: Option<Duration>) {
        self.decoder.meter().server(waited);
    }
}

impl<R: tokio::io::AsyncRead + Unpin> Items for Decoder<'_, R> {
    async fn next(&mut self) -> Result<Item> {
        Decoder::next(self).await
    }
    fn server(&mut self, waited: Option<Duration>) {
        self.meter().server(waited);
    }
}

/// Waits for PostgreSQL and reports the wait while it lasts.
async fn on_server<T>(
    items: &mut impl Items,
    work: impl std::future::Future<Output = std::result::Result<T, tokio_postgres::Error>>,
) -> Result<T> {
    let started = tokio::time::Instant::now();
    let mut work = std::pin::pin!(work);
    loop {
        tokio::select! {
            result = &mut work => {
                items.server(None);
                return Ok(result?);
            }
            _ = tokio::time::sleep(super::stream::SERVER_TICK) => items.server(Some(started.elapsed())),
        }
    }
}

/// Applies admitted items in the caller's transaction.
pub(super) async fn apply_items(c: &Client, decoding: &mut impl Items) -> Result<()> {
    loop {
        match decoding.next().await? {
            // The extended protocol: PostgreSQL parses the text as one prepared
            // statement and refuses it if it holds more than one command, whatever
            // the session's settings make of quotes and escapes.
            Item::Sql(sql) => {
                on_server(decoding, c.execute(sql.as_str(), &[])).await?;
            }
            Item::Copy(sql) => {
                let sink = c.copy_in::<_, Bytes>(sql.as_str()).await?;
                futures_util::pin_mut!(sink);
                loop {
                    match decoding.next().await? {
                        Item::Data(data) => sink.as_mut().send(data).await?,
                        Item::CopyEnd => break,
                        _ => {
                            return Err(Error::new(
                                "The decoded COPY data did not end before the next statement.",
                            ));
                        }
                    }
                }
                on_server(decoding, sink.finish()).await?;
            }
            Item::End => return Ok(()),
            Item::Data(_) | Item::CopyEnd => {
                return Err(Error::new("COPY data appeared outside a COPY statement."));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR-016 revision 2, review B1: a statement that one lexer reads as one command
    /// and PostgreSQL, after a settings change, reads as several. Fed to the apply
    /// path below the archive fingerprint check, it must leave nothing committed.
    #[cfg(feature = "fixtures")]
    #[tokio::test]
    #[ignore = "requires the DataStratum loopback PostgreSQL fixture"]
    async fn a_statement_the_server_reads_as_several_commands_is_refused_and_rolled_back() {
        use std::env;
        let mut config = crate::Config::new();
        config
            .host(env::var("PGHOST").unwrap())
            .port(env::var("PGPORT").unwrap().parse().unwrap())
            .dbname(env::var("PGDATABASE").unwrap())
            .user(env::var("PGUSER").unwrap())
            .password(env::var("PGPASSWORD").unwrap());
        let session = crate::Session::connect_loopback_fixture(config)
            .await
            .unwrap();
        let c = super::super::catalog::client(&session).unwrap();
        let probe = format!("ds_b1_{}", Uuid::new_v4().simple());
        let stop = AtomicBool::new(false);
        let applied = |text: String| {
            let meter = Meter::new(Step::Applying, &stop, &no_progress);
            async move {
                let mut decoder = Decoder::new(text.as_bytes(), "K", meter);
                apply_items(c, &mut decoder).await
            }
        };
        let missing = || async {
            c.query_one("SELECT pg_catalog.to_regclass($1) IS NULL", &[&probe])
                .await
                .unwrap()
                .get::<_, bool>(0)
        };

        // The archive as the review gives it: the setting is refused before anything runs.
        c.batch_execute(&format!("BEGIN; CREATE TABLE {probe}(id int)"))
            .await
            .unwrap();
        let archive = "\\restrict K\nSET standard_conforming_strings = off;\nSELECT 'x\\' '; COMMIT; --';\n\\unrestrict K\n";
        let error = applied(archive.to_owned()).await.unwrap_err();
        assert!(
            error.message.contains("standard_conforming_strings"),
            "{}",
            error.message
        );
        assert_eq!(
            session.transaction_status(),
            crate::TransactionStatus::Active
        );
        c.batch_execute("ROLLBACK").await.unwrap();
        assert!(missing().await);

        // With the setting already off, PostgreSQL itself refuses the second line as
        // more than one command. Nothing commits.
        c.batch_execute(&format!(
            "BEGIN; CREATE TABLE {probe}(id int); SET LOCAL standard_conforming_strings = off"
        ))
        .await
        .unwrap();
        let archive = "\\restrict K\nSELECT 'x\\' '; COMMIT; --';\n\\unrestrict K\n";
        let error = applied(archive.to_owned()).await.unwrap_err();
        // 42601: "cannot insert multiple commands into a prepared statement".
        assert_eq!(
            error.sqlstate.as_deref(),
            Some("42601"),
            "{}",
            error.message
        );
        assert_ne!(session.transaction_status(), crate::TransactionStatus::Idle);
        c.batch_execute("ROLLBACK").await.unwrap();
        assert!(missing().await);

        // Ordinary statements still apply through the same path.
        c.batch_execute("BEGIN").await.unwrap();
        let archive = format!(
            "\\restrict K\nSET standard_conforming_strings = on;\nCREATE TABLE {probe}(v text);\nCOPY {probe} (v) FROM stdin;\na\\\\b\n\\.\nSELECT pg_catalog.set_config('search_path', '', false);\n\\unrestrict K\n"
        );
        applied(archive).await.unwrap();
        let value: String = c
            .query_one(&format!("SELECT v FROM public.{probe}"), &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(value, "a\\b");
        c.batch_execute("ROLLBACK").await.unwrap();
        assert!(missing().await);
    }
    #[cfg(unix)]
    #[test]
    fn utility_passfile_has_libpq_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let mut cmd = Command::new("pg_dump");
        let file = attach(&mut cmd, "PGPASSFILE", b"fixture").unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    #[cfg(windows)]
    #[test]
    fn utility_root_certificate_allows_crt_read_sharing_and_is_removed_on_drop() {
        use std::os::windows::fs::OpenOptionsExt;
        let mut cmd = Command::new("pg_dump");
        let fixture = include_bytes!("../../../profiles/tests/fixtures/mongo-ca.pem");
        let attached = attach(&mut cmd, "PGSSLROOTCERT", fixture).unwrap();
        let path = attached.path().to_path_buf();
        let mut bytes = Vec::new();
        // FILE_SHARE_READ | FILE_SHARE_WRITE, the sharing used by a CRT reader.
        File::options()
            .read(true)
            .share_mode(3)
            .open(&path)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(
            native_tls::Certificate::from_pem(&bytes)
                .unwrap()
                .to_der()
                .unwrap(),
            native_tls::Certificate::from_pem(fixture)
                .unwrap()
                .to_der()
                .unwrap()
        );
        drop(attached);
        assert!(!path.exists());
    }
    #[test]
    fn too_little_free_space_is_refused_with_both_sizes() {
        let dir = std::env::temp_dir();
        assert!(ensure_space(&dir, 1, "The archive folder").is_ok());
        #[cfg(unix)]
        {
            let error = ensure_space(&dir, u64::MAX, "The archive folder").unwrap_err();
            assert!(
                error.message.starts_with("The archive folder needs ")
                    && error.message.contains(" is free. Free some space"),
                "{}",
                error.message
            );
            assert!(free_space(&dir).is_some_and(|free| free > 0));
        }
    }

    #[tokio::test]
    async fn a_listing_limit_includes_every_byte_and_never_writes_an_overflow() {
        let stop = AtomicBool::new(false);
        let mut meter = Meter::new(Step::Checking, &stop, &no_progress);
        let data = b"fixture";
        let mut input = &data[..];
        let mut output = Vec::new();
        let copied = copy_metered(&mut input, &mut output, Some(7), &mut meter, None);
        assert_eq!(copied.await.unwrap().0, 7);
        assert_eq!(output, data);
        let mut input = &data[..];
        let mut output = Vec::new();
        let copied = copy_metered(&mut input, &mut output, Some(6), &mut meter, None);
        assert!(copied.await.is_err());
        assert!(output.is_empty());
    }
}
