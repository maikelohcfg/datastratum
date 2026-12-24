//! OpenSSH routes from a saved profile to its one logical database endpoint.
//! Each database connection gets a private `ssh -W` stdio channel. Drivers that
//! can only dial TCP receive an owned loopback `Forward` built on the route.

use datastratum_core::SshSettings;
use datastratum_ssh::{Channel, Route};
use std::{io, process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;
mod trust;
mod utility_peer;

const NO_CONFIG: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

pub struct Tunnel {
    trust: trust::HostKeyFile,
    bastion: SshSettings,
    forward: String,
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
    /// Route to `database`:`port` as the bastion resolves it. The database
    /// host is the logical name the driver also verifies with TLS.
    pub fn new(
        database: &str,
        port: u16,
        bastion: &SshSettings,
        pinned: &str,
    ) -> Result<Self, &'static str> {
        if port == 0 {
            return Err("Invalid database port.");
        }
        let trust =
            trust::create(pinned).map_err(|_| "Could not prepare the private pinned host key.")?;
        let database =
            datastratum_profiles::canonical_host(database).ok_or("Invalid database host.")?;
        let host =
            datastratum_profiles::canonical_host(&bastion.host).ok_or("Invalid bastion host.")?;
        let remote = if database.contains(':') {
            format!("[{database}]")
        } else {
            database
        };
        let mut bastion = bastion.clone();
        bastion.host = host;
        Ok(Self {
            trust,
            bastion,
            forward: format!("{remote}:{port}"),
        })
    }
}

impl Route for Tunnel {
    fn owns_utility_socket(&self, pid: u32, client_port: u16, server_port: u16) -> bool {
        utility_peer::owns(pid, client_port, server_port)
    }

    fn open(&self) -> io::Result<Channel> {
        let bastion = &self.bastion;
        let path = self
            .trust
            .path()?
            .to_string_lossy()
            .replace('\\', "/")
            .replace('%', "%%")
            .replace('"', "\\\"");
        let known_hosts = format!("UserKnownHostsFile=\"{path}\"");
        let mut ssh = Command::new("ssh");
        ssh.env_remove("DATASTRATUM_AI_REMOTE_BEARER");
        ssh.args([
            "-F",
            NO_CONFIG,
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
            "-W",
            &self.forward,
            "--",
            &bastion.host,
        ])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        Channel::from_child(ssh.spawn()?)
    }
}
