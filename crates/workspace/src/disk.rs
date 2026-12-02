//! Directory-relative, read-only access. Entries supplied by a manifest never become ambient paths.
use super::{Error, Result};
use std::{
    ffi::OsStr,
    fs::{File, Metadata},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Id {
    pub volume: u64,
    pub index: u64,
    pub birth: Option<u128>,
}
#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    pub id: Id,
    pub length: u64,
    modified: SystemTime,
    changed: i128,
}

pub(super) fn root_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(Error::Unsafe);
    }
    #[cfg(windows)]
    local_drive(path)?;
    let chosen = match (path.parent(), path.file_name()) {
        // The chooser supplies an absolute native path. Resolve its enclosing directory
        // once (e.g. macOS /var), then open each canonical component without following links.
        (Some(parent), Some(leaf)) => parent
            .canonicalize()
            .map_err(|_| Error::Unavailable)?
            .join(leaf),
        _ => path.to_owned(),
    };
    #[cfg(windows)]
    local_drive(&chosen)?;
    Ok(chosen)
}
#[cfg(windows)]
fn local_drive(path: &Path) -> Result<()> {
    use std::path::Prefix;
    match path.components().next() {
        Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
        {
            Ok(())
        }
        _ => Err(Error::Unsafe),
    }
}

fn root_handle(path: &Path) -> Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path).map_err(|_| Error::Unavailable)
}
pub(super) fn open_root(path: &Path) -> Result<File> {
    let mut anchor = PathBuf::new();
    let mut file = None;
    for component in path.components() {
        match component {
            Component::Prefix(part) => anchor.push(part.as_os_str()),
            Component::RootDir => {
                anchor.push(component.as_os_str());
                file = Some(root_handle(&anchor)?);
            }
            Component::Normal(name) => {
                file = Some(open_child(file.as_ref().ok_or(Error::Unsafe)?, name, true)?)
            }
            _ => return Err(Error::Unsafe),
        }
    }
    file.ok_or(Error::Unsafe)
}

#[cfg(unix)]
fn open_child(parent: &File, name: &OsStr, directory: bool) -> Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let name = CString::new(name.as_bytes()).map_err(|_| Error::Unsafe)?;
    let mut preflight = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            preflight.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(Error::Unavailable);
    }
    let mode = unsafe { preflight.assume_init() }.st_mode & libc::S_IFMT;
    if mode
        != if directory {
            libc::S_IFDIR
        } else {
            libc::S_IFREG
        }
    {
        return Err(Error::Unsafe);
    }
    let flags = libc::O_RDONLY
        | libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | libc::O_NONBLOCK
        | libc::O_NOCTTY
        | if directory { libc::O_DIRECTORY } else { 0 };
    // Each supplied name is a single validated component. The parent descriptor binds
    // the kernel lookup; there is no check-then-open through a mutable ancestor path.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        let error = std::io::Error::last_os_error();
        return Err(match error.raw_os_error() {
            Some(libc::ELOOP | libc::ENOTDIR) => Error::Unsafe,
            _ => Error::Unavailable,
        });
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
#[cfg(windows)]
fn open_child(parent: &File, name: &OsStr, directory: bool) -> Result<File> {
    use cap_primitives::fs::{OpenOptions, OpenOptionsExt, open};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(
        FILE_FLAG_OPEN_REPARSE_POINT
            | if directory {
                FILE_FLAG_BACKUP_SEMANTICS
            } else {
                0
            },
    );
    // cap-primitives uses NtCreateFile relative to the supplied parent handle. Request
    // the reparse point itself and reject the attribute, including non-symlink junctions.
    let file = open(parent, Path::new(name), &options).map_err(|_| Error::Unavailable)?;
    let metadata = file.metadata().map_err(|_| Error::Unavailable)?;
    if reparse(&metadata) || directory != metadata.is_dir() {
        return Err(Error::Unsafe);
    }
    Ok(file)
}
#[cfg(windows)]
fn reparse(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
        != 0
}

pub(super) fn regular_file(root: &File, path: &str, volume: u64) -> Result<File> {
    #[cfg(target_os = "linux")]
    let root_mount = mount_id(root)?;
    let mut parent = root.try_clone().map_err(|_| Error::Unavailable)?;
    let mut parts = path.split('/').peekable();
    while let Some(name) = parts.next() {
        let dir = parts.peek().is_some();
        let element = open_child(&parent, OsStr::new(name), dir)?;
        let id = if dir {
            directory_id(&element)?
        } else {
            stamp(&element)?.id
        };
        if id.volume != volume {
            return Err(Error::Unsafe);
        }
        #[cfg(target_os = "linux")]
        if mount_id(&element)? != root_mount {
            return Err(Error::Unsafe);
        }
        parent = element;
    }
    Ok(parent)
}

// A bind mount can expose an unrelated tree on the same st_dev. Compare mount IDs
// of the actual open descriptors; a missing procfs fails closed before any file read.
#[cfg(target_os = "linux")]
fn mount_id(file: &File) -> Result<u64> {
    use std::io::{BufRead, BufReader, Read};
    use std::os::fd::AsRawFd;
    let info = File::open(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))
        .map_err(|_| Error::Unavailable)?;
    for line in BufReader::new(info.take(4096)).lines() {
        let line = line.map_err(|_| Error::Unavailable)?;
        if let Some(id) = line.strip_prefix("mnt_id:") {
            return id.trim().parse().map_err(|_| Error::Unavailable);
        }
    }
    Err(Error::Unavailable)
}

fn birth(meta: &Metadata) -> Option<u128> {
    meta.created()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}
#[cfg(unix)]
fn details(_: &File, meta: &Metadata) -> Result<(Id, u64, i128)> {
    use std::os::unix::fs::MetadataExt;
    Ok((
        Id {
            volume: meta.dev(),
            index: meta.ino(),
            birth: birth(meta),
        },
        meta.nlink(),
        i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()),
    ))
}
#[cfg(windows)]
fn details(file: &File, meta: &Metadata) -> Result<(Id, u64, i128)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };
    if reparse(meta) {
        return Err(Error::Unsafe);
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        } == 0
    {
        return Err(Error::Unavailable);
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((
        Id {
            volume: u64::from(info.dwVolumeSerialNumber),
            index,
            birth: birth(meta),
        },
        u64::from(info.nNumberOfLinks),
        i128::from(basic.ChangeTime),
    ))
}

pub(super) fn directory_id(file: &File) -> Result<Id> {
    let meta = file.metadata().map_err(|_| Error::Unavailable)?;
    if !meta.is_dir() {
        return Err(Error::Unsafe);
    }
    let (id, _, _) = details(file, &meta)?;
    Ok(id)
}
pub(super) fn stamp(file: &File) -> Result<Stamp> {
    let meta = file.metadata().map_err(|_| Error::Unavailable)?;
    if !meta.is_file() {
        return Err(Error::Unsafe);
    }
    let (id, links, changed) = details(file, &meta)?;
    if links != 1 {
        return Err(Error::Unsafe);
    }
    Ok(Stamp {
        id,
        length: meta.len(),
        modified: meta.modified().map_err(|_| Error::Unavailable)?,
        changed,
    })
}
