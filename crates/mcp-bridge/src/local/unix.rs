use crate::{invalid, private};
use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};
use tokio::net::{UnixListener, UnixStream};

pub(crate) type ServerSocket = UnixStream;
pub(crate) type ClientSocket = UnixStream;
const SOCKET: &str = "ipc";
#[derive(Clone)]
pub struct Endpoint(PathBuf);
fn uid() -> u32 {
    unsafe { libc::geteuid() }
}
impl Endpoint {
    pub fn for_state(state: &Path) -> io::Result<Self> {
        if !state.is_absolute() {
            return Err(invalid());
        }
        #[cfg(target_os = "macos")]
        {
            // Both processes get the same short per-user directory from Darwin,
            // including when a client launches its companion without TMPDIR.
            use std::os::unix::ffi::OsStrExt;
            let mut bytes = [0u8; libc::PATH_MAX as usize];
            let n = unsafe {
                libc::confstr(
                    libc::_CS_DARWIN_USER_TEMP_DIR,
                    bytes.as_mut_ptr().cast(),
                    bytes.len(),
                )
            };
            if n <= 1 || n > bytes.len() {
                return Err(private());
            }
            let root = Path::new(std::ffi::OsStr::from_bytes(&bytes[..n - 1]));
            let directory = root.join(format!("ds-mcp-{}", crate::state_digest(state)?));
            Ok(Self(directory))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(Self(state.join("external-mcp")))
        }
    }
    fn directory(&self, create: bool) -> io::Result<(File, PathBuf)> {
        let parent = self.0.parent().ok_or_else(private)?;
        #[cfg(not(target_os = "macos"))]
        if create {
            DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(parent)?;
        }
        let parent = parent.canonicalize()?;
        let user = uid();
        let m = fs::metadata(&parent)?;
        if m.uid() != user || m.mode() & 0o022 != 0 {
            return Err(private());
        }
        for ancestor in parent.ancestors().skip(1) {
            let m = fs::metadata(ancestor)?;
            if (m.uid() != user && m.uid() != 0)
                || (m.mode() & 0o022 != 0 && !(m.uid() == 0 && m.mode() & 0o1000 != 0))
            {
                return Err(private());
            }
        }
        let path = parent.join(self.0.file_name().ok_or_else(private)?);
        if create {
            match DirBuilder::new().mode(0o700).create(&path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                other => other?,
            }
        }
        let dir = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&path)?;
        let m = dir.metadata()?;
        if m.uid() != user || m.mode() & 0o777 != 0o700 {
            return Err(private());
        }
        // A saved state directory can exceed sun_path. Linux resolves this
        // short name through the inspected directory descriptor in each process.
        #[cfg(target_os = "linux")]
        let path = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        Ok((dir, path))
    }
    pub(crate) async fn connect(&self) -> io::Result<ClientSocket> {
        let (_directory, path) = self.directory(false)?;
        let path = path.join(SOCKET);
        let m = fs::symlink_metadata(&path)?;
        if !m.file_type().is_socket() || m.uid() != uid() || m.mode() & 0o777 != 0o600 {
            return Err(private());
        }
        let socket = UnixStream::connect(path).await?;
        verify(&socket)?;
        Ok(socket)
    }
}
fn verify(socket: &UnixStream) -> io::Result<()> {
    if socket.peer_cred()?.uid() == uid() {
        Ok(())
    } else {
        Err(private())
    }
}

#[cfg(target_os = "macos")]
fn configure_handoff(socket: &UnixStream) -> io::Result<()> {
    // Darwin's default AF_UNIX send buffer can split even a modest catalog
    // reply. The desktop must hand off a whole bounded reply in one write
    // while it holds disclosure authority. Leave room for the wire envelope.
    const SEND_BUFFER: libc::c_int = 64 * 1024;
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            std::ptr::from_ref(&SEND_BUFFER).cast(),
            std::mem::size_of_val(&SEND_BUFFER) as libc::socklen_t,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        // Reject this peer without tearing down the listener or existing peers.
        Err(private())
    }
}

pub(crate) struct Listener {
    socket: UnixListener,
    path: PathBuf,
    _lock: File,
    _directory: File,
}
impl Listener {
    pub(crate) fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        let (directory, base) = endpoint.directory(true)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(base.join("listener.lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let path = base.join(SOCKET);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_socket() && m.uid() == uid() => fs::remove_file(&path)?,
            Ok(_) => return Err(private()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let socket = UnixListener::bind(&path)?;
        fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        Ok(Self {
            socket,
            path,
            _lock: lock,
            _directory: directory,
        })
    }
    pub(crate) async fn accept(&mut self) -> io::Result<ServerSocket> {
        let (stream, _) = self.socket.accept().await?;
        verify(&stream)?;
        #[cfg(target_os = "macos")]
        configure_handoff(&stream)?;
        Ok(stream)
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn private_listener_sends_full_disclosure_frames_after_each_drain() {
        use crate::{
            MAX_ASSISTANT_RESPONSE,
            wire::{Reply, encode_within, recv_within},
        };
        use serde_json::value::RawValue;
        use std::time::Duration;
        use tokio::time::timeout;

        let state = std::env::temp_dir().join(format!(
            "ds-mcp-handoff-test-{}",
            crate::crypto::nonce::<16>().unwrap()
        ));
        let endpoint = Endpoint::for_state(&state).unwrap();
        let mut listener = Listener::bind(&endpoint).unwrap();
        let peer = endpoint.connect().await.unwrap();
        let accepted = listener.accept().await.unwrap();
        let payload = format!(
            "{{\"payload\":\"{}\"}}",
            "x".repeat(MAX_ASSISTANT_RESPONSE - r#"{"payload":""}"#.len())
        );
        assert_eq!(payload.len(), MAX_ASSISTANT_RESPONSE);
        let max = MAX_ASSISTANT_RESPONSE + 64;
        let frame = encode_within(
            &Reply::Assistant(RawValue::from_string(payload.clone()).unwrap()),
            max,
        )
        .unwrap();
        assert!(frame.len() > MAX_ASSISTANT_RESPONSE && frame.len() <= max);

        for _ in 0..2 {
            timeout(Duration::from_secs(5), accepted.writable())
                .await
                .unwrap()
                .unwrap();
            // No receiver drains the socket while this single write runs.
            assert_eq!(accepted.try_write(&frame).unwrap(), frame.len());
            let reply = timeout(Duration::from_secs(5), recv_within::<Reply>(&peer, max))
                .await
                .unwrap()
                .unwrap();
            let Reply::Assistant(body) = reply else {
                panic!("expected a full assistant reply");
            };
            assert_eq!(body.get(), payload);
        }

        drop(accepted);
        drop(peer);
        drop(listener);
        fs::remove_dir_all(&endpoint.0).unwrap();
    }

    #[tokio::test]
    async fn private_listener_isolates_states_and_recovers_an_abandoned_socket() {
        let root = std::env::temp_dir().join(format!(
            "ds-mcp-test-{}",
            crate::crypto::nonce::<16>().unwrap()
        ));
        let long = "long-test-state-".repeat(8);
        let first = Endpoint::for_state(&root.join(&long).join("first")).unwrap();
        let second = Endpoint::for_state(&root.join(long).join("second")).unwrap();
        assert!(first.connect().await.is_err());
        assert!(second.connect().await.is_err());
        let (handle, path) = first.directory(true).unwrap();
        assert_eq!(handle.metadata().unwrap().mode() & 0o777, 0o700);
        std::os::unix::net::UnixListener::bind(path.join(SOCKET)).unwrap();
        let mut active = Listener::bind(&first).unwrap();
        assert!(Listener::bind(&first).is_err());
        assert!(second.connect().await.is_err());
        let _client = first.connect().await.unwrap();
        active.accept().await.unwrap();
        drop(active);
        assert!(first.connect().await.is_err());
        let mut restarted = Listener::bind(&first).unwrap();
        let _client = first.connect().await.unwrap();
        restarted.accept().await.unwrap();
        drop(restarted);
        drop(handle);
        #[cfg(target_os = "macos")]
        fs::remove_dir_all(&first.0).unwrap();
        #[cfg(not(target_os = "macos"))]
        fs::remove_dir_all(&root).unwrap();
    }
}
