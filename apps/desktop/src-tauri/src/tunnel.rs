//! One local forward for an explicitly selected PostgreSQL endpoint.

use datastratum_core::{ProfileFields, SshSettings};
use std::{io::Write, net::TcpListener, process::Stdio, time::Duration};
use tempfile::NamedTempFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::time::{Instant, sleep, timeout};

const NO_CONFIG: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

pub struct Tunnel {
    _process: Child,
    _known_hosts: NamedTempFile,
    pub port: u16,
}

pub async fn observe(bastion: &SshSettings) -> Result<String, &'static str> {
    let host =
        datastratum_profiles::canonical_host(&bastion.host).ok_or("Invalid bastion host.")?;
    let mut scan = Command::new("ssh-keyscan");
    scan.env_remove("DATASTRATUM_AI_REMOTE_BEARER");
    scan.args([
        "-T",
        "4",
        "-t",
        "ed25519",
        "-p",
        &bastion.port.to_string(),
        &host,
    ])
    .kill_on_drop(true)
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .stdout(Stdio::piped());
    let mut child = scan
        .spawn()
        .map_err(|_| "The system OpenSSH key scanner is unavailable.")?;
    let stdout = child
        .stdout
        .take()
        .ok_or("Could not inspect the bastion.")?;
    let mut output = Vec::new();
    timeout(Duration::from_secs(6), async {
        stdout.take(16_385).read_to_end(&mut output).await?;
        if output.len() > 16_384 {
            return Err(std::io::Error::other("limit"));
        }
        child.wait().await
    })
    .await
    .map_err(|_| "The bastion did not respond in time.")?
    .map_err(|_| "Could not inspect the bastion host key.")?;
    let mut presented = None;
    for line in std::str::from_utf8(&output)
        .map_err(|_| "Invalid SSH host key.")?
        .lines()
    {
        if line.starts_with('#') {
            continue;
        }
        let parts: Vec<_> = line.split_ascii_whitespace().collect();
        let [_, "ssh-ed25519", encoded] = parts.as_slice() else {
            continue;
        };
        let key = format!("ssh-ed25519 {encoded}");
        datastratum_profiles::fingerprint(&key).map_err(|_| "Invalid SSH host key.")?;
        if presented.as_ref().is_some_and(|known| known != &key) {
            return Err("The bastion presented multiple different host keys.");
        }
        presented = Some(key);
    }
    presented.ok_or("The bastion did not present an Ed25519 host key.")
}

impl Tunnel {
    pub async fn open(
        fields: &ProfileFields,
        bastion: &SshSettings,
        pinned: &str,
    ) -> Result<Self, &'static str> {
        datastratum_profiles::fingerprint(pinned).map_err(|_| "Invalid pinned host key.")?;
        let mut trust = NamedTempFile::new().map_err(|_| "Could not create private SSH state.")?;
        writeln!(trust, "datastratum-verified-bastion {pinned}")
            .and_then(|_| trust.flush())
            .map_err(|_| "Could not prepare the pinned host key.")?;
        let path = trust
            .path()
            .to_string_lossy()
            .replace('\\', "/")
            .replace('%', "%%")
            .replace('"', "\\\"");
        let known_hosts = format!("UserKnownHostsFile=\"{path}\"");
        let reservation = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|_| "No local tunnel port is available.")?;
        let port = reservation
            .local_addr()
            .map_err(|_| "No local tunnel port is available.")?
            .port();
        let database =
            datastratum_profiles::canonical_host(&fields.host).ok_or("Invalid database host.")?;
        let host =
            datastratum_profiles::canonical_host(&bastion.host).ok_or("Invalid bastion host.")?;
        let remote = if database.contains(':') {
            format!("[{database}]")
        } else {
            database
        };
        let forward = format!("127.0.0.1:{port}:{remote}:{}", fields.port);
        drop(reservation);
        let mut ssh = Command::new("ssh");
        ssh.env_remove("DATASTRATUM_AI_REMOTE_BEARER");
        ssh.args([
            "-F",
            NO_CONFIG,
            "-N",
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "PreferredAuthentications=publickey",
            "-o",
            "IdentityFile=none",
            "-o",
            "ForwardAgent=no",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "HostKeyAlgorithms=ssh-ed25519",
            "-o",
            "HostKeyAlias=datastratum-verified-bastion",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ConnectionAttempts=1",
            "-o",
            "ConnectTimeout=5",
            "-o",
            &known_hosts,
            "-o",
            &format!("GlobalKnownHostsFile={NO_CONFIG}"),
            "-p",
            &bastion.port.to_string(),
            "-l",
            &bastion.username,
            "-L",
            &forward,
            "--",
            &host,
        ])
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        let mut process = ssh
            .spawn()
            .map_err(|_| "The system OpenSSH client is unavailable.")?;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if process
                .try_wait()
                .map_err(|_| "Could not inspect the SSH tunnel.")?
                .is_some()
            {
                return Err("SSH could not establish the pinned tunnel using the local SSH agent.");
            }
            if let Ok(mut socket) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                // Verify that the destination offers PostgreSQL TLS before authenticating.
                let result = tokio::time::timeout_at(deadline, async {
                    socket.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).await?;
                    socket.read_u8().await
                })
                .await;
                if matches!(result, Ok(Ok(b'S'))) && process.try_wait().is_ok_and(|s| s.is_none()) {
                    return Ok(Self {
                        _process: process,
                        _known_hosts: trust,
                        port,
                    });
                }
                return Err("The forwarded PostgreSQL endpoint did not offer TLS.");
            }
            if Instant::now() >= deadline {
                return Err("The pinned SSH tunnel timed out.");
            }
            sleep(Duration::from_millis(40)).await;
        }
    }
}
