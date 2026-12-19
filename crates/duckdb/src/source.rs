use crate::{Error, Kind, Result, SourceKind};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawFd,
    };
    pub type Id = (u64, u128);
    fn info(m: fs::Metadata) -> (Id, u64) {
        ((m.dev(), u128::from(m.ino())), m.nlink())
    }
    pub fn identity(file: &File) -> io::Result<(Id, u64)> {
        file.metadata().map(info)
    }
    pub fn entry(path: &Path) -> io::Result<(Id, u64)> {
        fs::metadata(path).map(info)
    }
    pub fn pin(path: &Path) -> io::Result<File> {
        // A concurrently substituted FIFO cannot block admission.
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)
    }
    pub(crate) fn descriptor_path(pin: &File) -> PathBuf {
        let dir = if cfg!(target_os = "linux") {
            "/proc/self/fd"
        } else {
            "/dev/fd"
        };
        Path::new(dir).join(pin.as_raw_fd().to_string())
    }
    pub struct EnginePath {
        pub path: PathBuf,
        _aliases: Option<tempfile::TempDir>,
        _directory: Option<File>,
    }
    impl EnginePath {
        pub fn new(pin: &File, original: &Path, kind: SourceKind) -> Result<Self> {
            // Resolve via the held descriptor even if the directory entry is replaced mid-query.
            let descriptor = descriptor_path(pin);
            if kind == SourceKind::Parquet {
                return Ok(Self {
                    path: descriptor,
                    _aliases: None,
                    _directory: None,
                });
            }
            // Preserve the selected database's catalog name. Only this private alias is created.
            let aliases = tempfile::Builder::new()
                .prefix("datastratum-duckdb-")
                .tempdir()?;
            let path = aliases
                .path()
                .join(original.file_name().ok_or(Kind::Invalid)?);
            std::os::unix::fs::symlink(descriptor, &path)?;
            Ok(Self {
                path,
                _aliases: Some(aliases),
                _directory: None,
            })
        }
        pub fn writable(original: &Path) -> Result<Self> {
            let parent = original.parent().ok_or(Kind::Invalid)?;
            let directory = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(parent)?;
            let metadata = directory.metadata()?;
            let uid = unsafe { libc::geteuid() };
            if metadata.uid() != uid || metadata.mode() & 0o022 != 0 {
                return Err(Kind::Permission.into());
            }
            let name = original.file_name().ok_or(Kind::Invalid)?;
            #[cfg(target_os = "linux")]
            let path = descriptor_path(&directory).join(name);
            #[cfg(not(target_os = "linux"))]
            let path = {
                datastratum_workspace::unix_permissions::check_private(&directory)?;
                // The isolated writer is the only owner of its process working directory.
                if unsafe { libc::fchdir(directory.as_raw_fd()) } != 0 {
                    return Err(io::Error::last_os_error().into());
                }
                Path::new(".").join(name)
            };
            Ok(Self {
                path,
                _aliases: None,
                _directory: Some(directory),
            })
        }
        #[cfg(target_os = "macos")]
        pub fn verify_held_directory(&self) -> Result<()> {
            let directory = self._directory.as_ref().ok_or(Kind::Changed)?;
            datastratum_workspace::unix_permissions::check_private(directory)?;
            Ok(())
        }
    }
}
#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::*;
    pub type Id = (u64, u128);
    pub fn identity(file: &File) -> io::Result<(Id, u64)> {
        // Resolve identity on the held handle, including ReFS's 128-bit file ID.
        let handle = file.as_raw_handle();
        let mut legacy = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        if unsafe { GetFileInformationByHandle(handle, legacy.as_mut_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let legacy = unsafe { legacy.assume_init() };
        let mut extended = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
        let id = if unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                extended.as_mut_ptr().cast(),
                std::mem::size_of_val(&extended) as u32,
            )
        } != 0
        {
            let ext = unsafe { extended.assume_init() };
            (
                ext.VolumeSerialNumber,
                u128::from_le_bytes(ext.FileId.Identifier),
            )
        } else {
            (
                u64::from(legacy.dwVolumeSerialNumber),
                u128::from(
                    (u64::from(legacy.nFileIndexHigh) << 32) | u64::from(legacy.nFileIndexLow),
                ),
            )
        };
        if id.1 == 0 {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok((id, u64::from(legacy.nNumberOfLinks)))
    }
    fn attributes(path: &Path, share: u32) -> io::Result<File> {
        fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    }
    pub fn entry(path: &Path) -> io::Result<(Id, u64)> {
        identity(&attributes(
            path,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )?)
    }
    pub fn pin(path: &Path) -> io::Result<File> {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(path)
    }
    pub struct EnginePath {
        pub path: PathBuf,
        _directories: Vec<File>,
    }
    impl EnginePath {
        pub fn new(_pin: &File, original: &Path, _kind: SourceKind) -> Result<Self> {
            // Hold every resolved directory without delete sharing. The source file pin has the same policy.
            let directories = original
                .ancestors()
                .skip(1)
                .map(|p| attributes(p, FILE_SHARE_READ | FILE_SHARE_WRITE))
                .collect::<io::Result<_>>()?;
            Ok(Self {
                path: original.into(),
                _directories: directories,
            })
        }
        pub fn writable(original: &Path) -> Result<Self> {
            let parent = original.parent().ok_or(Kind::Invalid)?;
            datastratum_workspace::windows_acl::check_private_file_directory(parent)
                .map_err(|_| Kind::Permission)?;
            let directories = original
                .ancestors()
                .skip(1)
                .map(|p| attributes(p, FILE_SHARE_READ | FILE_SHARE_WRITE))
                .collect::<io::Result<_>>()?;
            Ok(Self {
                path: original.into(),
                _directories: directories,
            })
        }
    }
}
fn old_wal(path: &Path) -> Result<bool> {
    let mut sidecar = path.as_os_str().to_os_string();
    sidecar.push(".wal");
    match fs::symlink_metadata(sidecar) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(crate) use platform::EnginePath;
#[cfg(unix)]
pub(crate) use platform::descriptor_path;

fn canonical_or_absent(path: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(resolved) => Ok(resolved),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
            let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            Ok(canonical_or_absent(parent)?.join(name))
        }
        Err(e) => Err(e),
    }
}
fn protect(root: &Path, source: &Path) -> Result<()> {
    let protected = canonical_or_absent(root)?;
    if source.starts_with(&protected) {
        return Err(Kind::Protected.into());
    }
    let entries = match fs::read_dir(&protected) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let root_id = platform::entry(&protected)?.0;
    if source
        .ancestors()
        .skip(1)
        .map(platform::entry)
        .collect::<io::Result<Vec<_>>>()?
        .iter()
        .any(|e| e.0 == root_id)
    {
        return Err(Kind::Protected.into());
    }
    // Private state can point outside its directory. Respect those targets and their journal files.
    for (n, item) in entries.enumerate() {
        if n >= 4096 {
            return Err(Kind::Limit.into());
        }
        let item = item?;
        if !item.file_type()?.is_symlink() {
            continue;
        }
        let target = match fs::canonicalize(item.path()) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if source.starts_with(&target)
            || ["-shm", "-wal", "-journal", ".wal"].iter().any(|suffix| {
                let mut sidecar = target.as_os_str().to_owned();
                sidecar.push(suffix);
                Path::new(&sidecar) == source
            })
        {
            return Err(Kind::Protected.into());
        }
    }
    Ok(())
}
pub(crate) struct Pinned {
    pub path: PathBuf,
    resolved: PathBuf,
    state: PathBuf,
    pin: File,
    identity: platform::Id,
    initial_size: u64,
    initial_modified: std::time::SystemTime,
}

/// A user-selected local file, held independently of later path resolution.
pub struct ReadOnlyFile(Pinned);

impl ReadOnlyFile {
    pub fn capture(path: &Path, private_state: &Path) -> Result<Self> {
        Ok(Self(Pinned::capture(path, private_state)?))
    }

    pub fn identity(&self) -> (u64, u128) {
        self.0.identity
    }

    /// The size the file had when it was selected.
    pub fn size(&self) -> u64 {
        self.0.initial_size
    }

    /// Read the selected contents in order without holding them. The identity,
    /// size and modification time are checked before the first byte and again
    /// when the end is reached.
    pub fn contents(&self) -> Result<Contents<'_>> {
        self.0.verify_contents_identity()?;
        Ok(Contents {
            file: &self.0,
            offset: 0,
            ended: false,
        })
    }

    pub fn read_bounded(&self, limit: usize) -> Result<Vec<u8>> {
        self.0.verify_contents_identity()?;
        let len = usize::try_from(self.0.initial_size).map_err(|_| Kind::Limit)?;
        if len > limit {
            return Err(Kind::Limit.into());
        }
        let mut bytes = vec![0; len];
        read_at(&self.0.pin, &mut bytes, 0)?;
        self.0.verify_contents_identity()?;
        Ok(bytes)
    }
}

/// A reader over a [`ReadOnlyFile`] from its first byte to the selected size.
pub struct Contents<'a> {
    file: &'a Pinned,
    offset: u64,
    ended: bool,
}

impl std::io::Read for Contents<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.file.initial_size - self.offset;
        if left == 0 {
            if !self.ended {
                self.file
                    .verify_contents_identity()
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
                self.ended = true;
            }
            return Ok(0);
        }
        let n = usize::try_from(left).map_or(buf.len(), |left| left.min(buf.len()));
        read_at(&self.file.pin, &mut buf[..n], self.offset)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        self.offset += n as u64;
        Ok(n)
    }
}

impl Pinned {
    pub fn id(&self) -> (u64, u128) {
        self.identity
    }
    pub fn engine_entry_matches(&self, path: &EnginePath) -> bool {
        platform::entry(&path.path).is_ok_and(|identity| identity == (self.identity, 1))
    }
    fn verify_contents_identity(&self) -> Result<()> {
        self.verify()?;
        self.same_contents()
    }

    pub fn matches_bytes(&self, expected: &[u8]) -> Result<bool> {
        self.verify_contents_identity()?;
        if self.initial_size != expected.len() as u64 {
            return Ok(false);
        }
        let mut buf = [0; 16 * 1024];
        let mut offset = 0;
        for chunk in expected.chunks(buf.len()) {
            let target = &mut buf[..chunk.len()];
            read_at(&self.pin, target, offset)?;
            if target != chunk {
                return Ok(false);
            }
            offset += chunk.len() as u64;
        }
        self.verify_contents_identity()?;
        Ok(true)
    }
    pub fn capture(path: &Path, state: &Path) -> Result<Self> {
        if !path.is_absolute() || !state.is_absolute() || path.to_str().is_none() {
            return Err(Kind::Invalid.into());
        }
        #[cfg(windows)]
        if !matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
            || path
                .components()
                .skip(1)
                .any(|p| p.as_os_str().to_string_lossy().contains(':'))
        {
            return Err(Kind::Protected.into());
        }
        let resolved = fs::canonicalize(path)?;
        let st = fs::metadata(&resolved)?;
        if !st.is_file() {
            return Err(Kind::Invalid.into());
        }
        protect(state, &resolved)?;
        let file = platform::pin(&resolved)?;
        let (id, links) = platform::identity(&file)?;
        if links != 1 || !file.metadata()?.is_file() {
            return Err(Kind::Protected.into());
        }
        let captured = Self {
            path: path.into(),
            resolved,
            state: state.into(),
            initial_size: file.metadata()?.len(),
            initial_modified: file.metadata()?.modified()?,
            pin: file,
            identity: id,
        };
        captured.verify()?;
        Ok(captured)
    }
    pub fn verify(&self) -> Result<()> {
        if fs::canonicalize(&self.path)? != self.resolved
            || platform::entry(&self.resolved)? != (self.identity, 1)
        {
            return Err(Kind::Changed.into());
        }
        protect(&self.state, &self.resolved)
    }
    pub fn same_contents(&self) -> Result<()> {
        let actual = self.pin.metadata()?;
        if actual.len() != self.initial_size || actual.modified()? != self.initial_modified {
            return Err(Kind::Changed.into());
        }
        Ok(())
    }
    pub fn ready(&self, kind: SourceKind) -> Result<()> {
        self.verify()?;
        if kind == SourceKind::Parquet {
            self.same_contents()?;
        }
        if kind == SourceKind::Database && old_wal(&self.resolved)? {
            return Err(Kind::Locked.into());
        }
        Ok(())
    }
    pub fn engine_path(&self, kind: SourceKind) -> Result<EnginePath> {
        self.ready(kind)?;
        EnginePath::new(&self.pin, &self.resolved, kind)
    }
    pub fn writer_path(&self) -> Result<EnginePath> {
        self.verify_writer()?;
        let path = EnginePath::writable(&self.resolved)?;
        if !self.engine_entry_matches(&path) {
            return Err(Kind::Changed.into());
        }
        Ok(path)
    }
    #[cfg(unix)]
    pub fn verify_writer(&self) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        self.verify()?;
        let uid = unsafe { libc::geteuid() };
        let parent = self.resolved.parent().ok_or(Kind::Invalid)?;
        let directory = fs::metadata(parent)?;
        if directory.uid() != uid || directory.mode() & 0o022 != 0 {
            return Err(Kind::Permission.into());
        }
        #[cfg(target_os = "macos")]
        datastratum_workspace::unix_permissions::check_private(&self.pin)?;
        let mut wal = self.resolved.as_os_str().to_os_string();
        wal.push(".wal");
        let wal = Path::new(&wal);
        for path in [self.resolved.as_path(), wal] {
            let metadata = match fs::symlink_metadata(path) {
                Ok(metadata) => metadata,
                Err(e) if path == wal && e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if !metadata.is_file()
                || metadata.nlink() != 1
                || metadata.uid() != uid
                || metadata.mode() & 0o022 != 0
            {
                return Err(Kind::Protected.into());
            }
            protect(&self.state, path)?;
            #[cfg(target_os = "macos")]
            if path == wal {
                datastratum_workspace::unix_permissions::check_private(&platform::pin(path)?)?;
            }
        }
        Ok(())
    }
    #[cfg(windows)]
    pub fn verify_writer(&self) -> Result<()> {
        use std::os::windows::fs::MetadataExt;
        self.verify()?;
        let parent = self.resolved.parent().ok_or(Kind::Invalid)?;
        datastratum_workspace::windows_acl::check_private_file_directory(parent)
            .map_err(|_| Kind::Permission)?;
        let mut wal = self.resolved.as_os_str().to_os_string();
        wal.push(".wal");
        let wal = Path::new(&wal);
        for path in [self.resolved.as_path(), wal] {
            let metadata = match fs::symlink_metadata(path) {
                Ok(metadata) => metadata,
                Err(e) if path == wal && e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if !metadata.is_file()
                || metadata.file_attributes() & 0x400 != 0
                || platform::entry(path)?.1 != 1
            {
                return Err(Kind::Protected.into());
            }
            datastratum_workspace::windows_acl::check(path, true).map_err(|_| Kind::Permission)?;
            protect(&self.state, path)?;
        }
        Ok(())
    }
    #[cfg(windows)]
    pub fn lock_parquet_for_import(&self) -> Result<(EnginePath, File)> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        // The engine reopens by name. Pin the directories and deny writes and
        // replacement for the whole byte comparison and native decode.
        let path = self.engine_path(SourceKind::Parquet)?;
        let locked = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path.path)
            .map_err(|error| {
                if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) {
                    Error {
                        kind: Kind::Locked,
                        native_type: Some("ERROR_SHARING_VIOLATION".into()),
                    }
                } else {
                    error.into()
                }
            })?;
        if platform::identity(&locked)? != (self.identity, 1) {
            return Err(Kind::Changed.into());
        }
        Ok((path, locked))
    }
    pub fn check_parquet(&self) -> Result<()> {
        check_parquet(&self.pin)
    }
}
pub(crate) fn check_parquet(file: &File) -> Result<()> {
    let len = file.metadata()?.len();
    if len < 12 {
        return Err(Kind::Invalid.into());
    }
    let mut first = [0u8; 4];
    let mut tail = [0u8; 8];
    read_at(file, &mut first, 0)?;
    read_at(file, &mut tail, len - 8)?;
    if &first != b"PAR1" || &tail[4..] != b"PAR1" {
        return Err(Kind::Invalid.into());
    }
    let footer = u32::from_le_bytes(tail[..4].try_into().unwrap()) as u64;
    if footer == 0 || footer > len - 12 {
        return Err(Kind::Invalid.into());
    }
    if footer > 8 * 1024 * 1024 {
        return Err(Kind::Limit.into());
    }
    Ok(())
}
fn read_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> Result<()> {
    while !buf.is_empty() {
        #[cfg(unix)]
        let read = std::os::unix::fs::FileExt::read_at(file, buf, offset)?;
        #[cfg(windows)]
        let read = std::os::windows::fs::FileExt::seek_read(file, buf, offset)?;
        if read == 0 {
            return Err(Error::from(Kind::Invalid));
        }
        offset += read as u64;
        buf = &mut buf[read..];
    }
    Ok(())
}
