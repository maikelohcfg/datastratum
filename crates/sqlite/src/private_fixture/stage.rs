//! Install a completely written sibling only if the selected name is still unused.
use super::{Failure, Intent, Location, Result};
use std::{fs::File, io, sync::Arc};
use uuid::Uuid;

#[cfg(unix)]
mod native {
    use super::*;
    use crate::platform;
    use std::{
        ffi::{CStr, CString},
        mem::MaybeUninit,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::MetadataExt},
        },
    };

    // Hold the private staging directory and the selected parent across all pathname changes.
    struct Scratch {
        parent: Arc<Location>,
        name: CString,
        dir: File,
    }
    fn syscall(rc: libc::c_int) -> io::Result<()> {
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    fn same(dir: &File, name: &CStr, file: &File) -> io::Result<bool> {
        let mut info = MaybeUninit::uninit();
        // SAFETY: name is one component and fstatat fills this stat on success.
        syscall(unsafe {
            libc::fstatat(
                dir.as_raw_fd(),
                name.as_ptr(),
                info.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        })?;
        let entry = unsafe { info.assume_init() };
        let meta = file.metadata()?;
        // `st_dev` is 32 bits wide on macOS and already 64 bits wide on Linux.
        #[allow(clippy::unnecessary_cast)]
        let device = entry.st_dev as u64;
        Ok(entry.st_ino == meta.ino() && device == meta.dev())
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            if same(&self.parent.parent, &self.name, &self.dir).unwrap_or(false) {
                // Never recursively remove a directory or remove unrecognized contents.
                unsafe {
                    libc::unlinkat(
                        self.parent.parent.as_raw_fd(),
                        self.name.as_ptr(),
                        libc::AT_REMOVEDIR,
                    )
                };
            }
        }
    }
    pub struct Stage {
        pub(crate) file: File,
        scratch: Scratch,
    }
    impl Stage {
        pub fn create(parent: Arc<Location>) -> Result<Self> {
            let name = CString::new(format!(".datastratum-{}.stage", Uuid::new_v4())).unwrap();
            // SAFETY: all directory FDs are borrowed from live File objects. The new directory is mode 0700.
            syscall(unsafe { libc::mkdirat(parent.parent.as_raw_fd(), name.as_ptr(), 0o700) })?;
            let fd = unsafe {
                libc::openat(
                    parent.parent.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error().into());
            }
            let dir = unsafe { File::from_raw_fd(fd) };
            let metadata = dir.metadata()?;
            if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
                return Err(Failure::Permission.into());
            }
            let scratch = Scratch { parent, name, dir };
            let file = platform::reserve(&scratch.dir, std::path::Path::new("data"))?;
            Ok(Self { file, scratch })
        }
        pub fn publish(self) -> Result<()> {
            let loc = &self.scratch.parent;
            loc.verify(Intent::Create)?;
            let name = CString::new(loc.target.file_name().ok_or(Failure::Invalid)?.as_bytes())
                .map_err(|_| Failure::Invalid)?;
            if !same(&self.scratch.dir, c"data", &self.file)? {
                return Err(Failure::Changed.into());
            }
            // Each operation uses two pinned directories. No existing destination can be displaced.
            #[cfg(target_os = "macos")]
            let rc = unsafe {
                libc::renameatx_np(
                    self.scratch.dir.as_raw_fd(),
                    c"data".as_ptr(),
                    loc.parent.as_raw_fd(),
                    name.as_ptr(),
                    libc::RENAME_EXCL,
                )
            };
            #[cfg(target_os = "linux")]
            let rc = unsafe {
                libc::renameat2(
                    self.scratch.dir.as_raw_fd(),
                    c"data".as_ptr(),
                    loc.parent.as_raw_fd(),
                    name.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            };
            syscall(rc)?;
            if !same(&loc.parent, &name, &self.file).unwrap_or(false)
                || loc.parent.sync_all().is_err()
                || loc.verify(Intent::Open).is_err()
            {
                return Err(Failure::CreateUncertain.into());
            }
            Ok(())
        }
    }
    impl Drop for Stage {
        fn drop(&mut self) {
            if same(&self.scratch.dir, c"data", &self.file).unwrap_or(false) {
                unsafe { libc::unlinkat(self.scratch.dir.as_raw_fd(), c"data".as_ptr(), 0) };
            }
        }
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::{
        mem::{offset_of, size_of, size_of_val},
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle},
        },
    };
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree},
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            CREATE_NEW, CreateFileW, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_DISPOSITION_INFO,
            FILE_RENAME_INFO, FileDispositionInfo, FileRenameInfo, GetVolumeInformationByHandleW,
            SetFileInformationByHandle,
        },
        System::SystemServices::FILE_PERSISTENT_ACLS,
    };
    pub struct Stage {
        pub(crate) file: File,
        parent: Arc<Location>,
        published: bool,
    }
    fn disposition(file: &File, delete: bool) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: delete };
        // SAFETY: the input buffer is a FILE_DISPOSITION_INFO and file owns its handle.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    impl Stage {
        pub fn create(parent: Arc<Location>) -> Result<Self> {
            let scratch = parent
                .target
                .with_file_name(format!(".datastratum-{}.stage", Uuid::new_v4()));
            let mut flags = 0;
            let null = std::ptr::null_mut();
            // Volumes without persistent ACLs cannot enforce an owner-only private staging file.
            if unsafe {
                GetVolumeInformationByHandleW(
                    parent.parent.as_raw_handle(),
                    null,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut flags,
                    null,
                    0,
                )
            } == 0
                || flags & FILE_PERSISTENT_ACLS == 0
            {
                return Err(Failure::Permission.into());
            }
            // Protected DACL: only this file's owner receives file access; no inherited ACEs.
            let sddl = windows_sys::core::w!("D:P(A;;FA;;;OW)");
            let mut descriptor = std::ptr::null_mut();
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl,
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error().into());
            }
            let security = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let name = scratch
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>();
            // SAFETY: the descriptor and NUL-terminated path stay live through CreateFileW.
            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE | DELETE,
                    0,
                    &security,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null_mut(),
                )
            };
            let error = io::Error::last_os_error();
            unsafe {
                LocalFree(descriptor);
            }
            if handle == INVALID_HANDLE_VALUE {
                return Err(error.into());
            }
            let file = unsafe { File::from_raw_handle(handle) };
            let staged = Self {
                file,
                parent,
                published: false,
            };
            disposition(&staged.file, true)?;
            Ok(staged)
        }
        pub fn publish(mut self) -> Result<()> {
            self.parent.verify(Intent::Create)?;
            let name = self
                .parent
                .target
                .as_os_str()
                .encode_wide()
                .collect::<Vec<_>>();
            let bytes = name.len() * 2;
            let size =
                (offset_of!(FILE_RENAME_INFO, FileName) + bytes).max(size_of::<FILE_RENAME_INFO>());
            let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
            let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
            disposition(&self.file, false)?;
            // SAFETY: storage is aligned for FILE_RENAME_INFO and includes its trailing UTF-16
            // name. ReplaceIfExists and RootDirectory remain zero for this full path rename.
            let ok = unsafe {
                (*info).FileNameLength = bytes as u32;
                std::ptr::copy_nonoverlapping(
                    name.as_ptr(),
                    (&raw mut (*info).FileName).cast(),
                    name.len(),
                );
                SetFileInformationByHandle(
                    self.file.as_raw_handle(),
                    FileRenameInfo,
                    info.cast(),
                    size as u32,
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                if std::fs::symlink_metadata(&self.parent.target).is_ok() {
                    return Err(Failure::Occupied.into());
                }
                return Err(error.into());
            }
            self.published = true;
            self.file.sync_all().map_err(|_| Failure::CreateUncertain)?;
            Ok(())
        }
    }
    impl Drop for Stage {
        fn drop(&mut self) {
            if !self.published {
                let _ = disposition(&self.file, true);
            }
        }
    }
}
pub(super) use native::Stage;
