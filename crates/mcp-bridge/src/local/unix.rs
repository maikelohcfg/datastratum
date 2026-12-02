use crate::{private, state_digest};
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
#[derive(Clone)]
pub struct Endpoint(PathBuf);
fn uid() -> u32 {
    unsafe { libc::geteuid() }
}
impl Endpoint {
    pub fn for_state(state: &Path) -> io::Result<Self> {
        // A fixed short directory also fits Darwin's 104-byte sockaddr_un.sun_path.
        Ok(Self(PathBuf::from("/tmp").join(format!(
            "datastratum-mcp-{}-{}",
            uid(),
            state_digest(state)?
        ))))
    }
    fn directory(&self, create: bool) -> io::Result<()> {
        if create {
            match DirBuilder::new().mode(0o700).create(&self.0) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                other => other?,
            }
        }
        let m = fs::symlink_metadata(&self.0)?;
        if !m.is_dir() || m.uid() != uid() || m.mode() & 0o777 != 0o700 {
            return Err(private());
        }
        Ok(())
    }
    pub(crate) async fn connect(&self) -> io::Result<ClientSocket> {
        self.directory(false)?;
        let path = self.0.join("desktop.sock");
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

pub(crate) struct Listener {
    socket: UnixListener,
    path: PathBuf,
    _lock: File,
}
impl Listener {
    pub(crate) fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        endpoint.directory(true)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(endpoint.0.join("listener.lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let path = endpoint.0.join("desktop.sock");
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
        })
    }
    pub(crate) async fn accept(&mut self) -> io::Result<ServerSocket> {
        let (stream, _) = self.socket.accept().await?;
        verify(&stream)?;
        Ok(stream)
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
