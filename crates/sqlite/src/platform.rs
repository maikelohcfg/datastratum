use super::{Error, Failure};
use rusqlite::Connection;
use std::fs::File;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Id(u64, u128);

impl Id {
    pub(crate) fn bytes(self) -> [u8; 24] {
        let mut bytes = [0; 24];
        bytes[..8].copy_from_slice(&self.0.to_be_bytes());
        bytes[8..].copy_from_slice(&self.1.to_be_bytes());
        bytes
    }
}

pub(crate) struct Info {
    pub id: Id,
    pub links: u64,
}

#[cfg(unix)]
mod native {
    use super::*;
    use crate::{Access, open_handle};
    use rusqlite::{FileControl, MAIN_DB};
    use std::ffi::CString;
    use std::fs;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    use std::sync::Mutex;

    fn info(m: fs::Metadata) -> Info {
        Info {
            id: Id(m.dev(), u128::from(m.ino())),
            links: m.nlink(),
        }
    }

    // One lstat observes the entry type and link count on the same inode.
    // In particular, no file is opened or re-statted while SQLite unlinks its journal.
    pub fn regular_single_link(path: &Path) -> io::Result<bool> {
        let metadata = fs::symlink_metadata(path)?;
        if metadata.is_file() && metadata.nlink() == 0 {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(metadata.is_file() && metadata.nlink() == 1)
    }
    pub fn at_path(path: &Path) -> io::Result<Info> {
        fs::metadata(path).map(info)
    }
    pub fn at_file(file: &File) -> io::Result<Info> {
        file.metadata().map(info)
    }
    pub fn directory(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    // A read-only SQLite VFS handle pins the selected inode without running SQL.
    // Closing an ordinary POSIX file descriptor to the same inode can release
    // another tab's process-wide record locks. SQLite's VFS coordinates closes.
    pub struct Pin {
        _handle: Mutex<Connection>,
    }
    impl Pin {
        pub fn capture(path: &Path, id: Id) -> Result<Self, Error> {
            let conn = open_handle(path, Access::ReadOnly)?;
            verify_database(&conn, path, id)?;
            Ok(Self {
                _handle: Mutex::new(conn),
            })
        }
    }
    pub fn verify_database(db: &Connection, path: &Path, id: Id) -> Result<(), Error> {
        let mut moved = 0;
        db.file_control(Some(MAIN_DB), FileControl::HasMoved(&mut moved))?;
        if moved != 0 || at_path(path)?.id != id {
            return Err(Failure::Changed.into());
        }
        Ok(())
    }
    pub fn reserve(dir: &File, path: &Path) -> io::Result<File> {
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let name = CString::new(name.as_bytes())?;
        // SAFETY: the directory descriptor is held by the selection and the
        // NUL-terminated name has exactly one component. We own the returned fd.
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::fs::OpenOptions;
    use std::mem::MaybeUninit;
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows_sys::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandle,
            GetFileInformationByHandleEx,
        },
    };

    fn info(handle: HANDLE) -> io::Result<Info> {
        let mut data = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: the handle is borrowed from a live File or SQLite connection.
        if unsafe { GetFileInformationByHandle(handle, data.as_mut_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let data = unsafe { data.assume_init() };
        // NTFS and ReFS expose a 128-bit identity. Older volumes may only
        // implement the legacy volume serial and 64-bit index.
        let mut extended = MaybeUninit::<FILE_ID_INFO>::uninit();
        let has_extended_id = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                extended.as_mut_ptr().cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        } != 0;
        let (volume, index) = if has_extended_id {
            let extended = unsafe { extended.assume_init() };
            (
                extended.VolumeSerialNumber,
                u128::from_le_bytes(extended.FileId.Identifier),
            )
        } else {
            (
                u64::from(data.dwVolumeSerialNumber),
                (u128::from(data.nFileIndexHigh) << 32) | u128::from(data.nFileIndexLow),
            )
        };
        // Some network providers cannot supply persistent IDs. Do not bind to zero.
        if index == 0 {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Info {
            id: Id(volume, index),
            links: u64::from(data.nNumberOfLinks),
        })
    }
    fn attributes(path: &Path, share: u32) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    }
    pub fn regular_single_link(path: &Path) -> io::Result<bool> {
        // Open the reparse point itself and share deletion with SQLite. All
        // remaining observations refer to this handle even if the name vanishes.
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(false);
        }
        let mut standard =
            MaybeUninit::<windows_sys::Win32::Storage::FileSystem::FILE_STANDARD_INFO>::uninit();
        // SAFETY: the kernel writes FILE_STANDARD_INFO to its exact-size buffer.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                windows_sys::Win32::Storage::FileSystem::FileStandardInfo,
                standard.as_mut_ptr().cast(),
                std::mem::size_of_val(&standard) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let standard = unsafe { standard.assume_init() };
        if standard.DeletePending || standard.NumberOfLinks == 0 {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(standard.NumberOfLinks == 1)
    }
    pub fn at_path(path: &Path) -> io::Result<Info> {
        at_file(&attributes(
            path,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )?)
    }
    pub fn at_file(file: &File) -> io::Result<Info> {
        info(file.as_raw_handle())
    }
    // Hold the directory without delete sharing for the lifetime of the selection.
    pub fn directory(path: &Path) -> io::Result<File> {
        attributes(path, FILE_SHARE_READ | FILE_SHARE_WRITE)
    }
    pub struct Pin {
        _handle: File,
    }
    impl Pin {
        pub fn capture(path: &Path, id: Id) -> Result<Self, Error> {
            let handle = attributes(path, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)?;
            if at_file(&handle)?.id != id {
                return Err(Failure::Changed.into());
            }
            Ok(Self { _handle: handle })
        }
    }
    pub fn verify_database(db: &Connection, path: &Path, id: Id) -> Result<(), Error> {
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: the bundled Windows VFS copies its live, borrowed HANDLE into
        // the supplied HANDLE pointer. We never close or retain that handle.
        let result = unsafe {
            rusqlite::ffi::sqlite3_file_control(
                db.handle(),
                c"main".as_ptr(),
                rusqlite::ffi::SQLITE_FCNTL_WIN32_GET_HANDLE,
                std::ptr::from_mut(&mut handle).cast(),
            )
        };
        if result != rusqlite::ffi::SQLITE_OK {
            return Err(Error {
                kind: Failure::Unavailable,
                code: Some(result),
            });
        }
        if info(handle)?.id != id || at_path(path)?.id != id {
            return Err(Failure::Changed.into());
        }
        Ok(())
    }
    pub fn reserve(_dir: &File, path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(path)
    }
}

pub(crate) use native::*;
