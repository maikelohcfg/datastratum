//! Validate permissions on held objects before writing private staged data.
use std::{fs::File, io, os::unix::fs::MetadataExt};

/// Check owner, group/other permissions, and Darwin extended permissions.
pub fn check_private(file: &File) -> io::Result<()> {
    let info = file.metadata()?;
    if info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(target_os = "macos")]
    darwin::check_acl(file)?;
    Ok(())
}

#[cfg(target_os = "macos")]
mod darwin {
    use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd, ptr};

    // Values and ABI from Darwin's sys/acl.h.
    const ACL_TYPE_EXTENDED: i32 = 0x100;
    const ACL_FIRST_ENTRY: i32 = 0;
    const ACL_NEXT_ENTRY: i32 = -1;
    const ACL_LAST_ENTRY: i32 = -2;
    const ACL_EXTENDED_ALLOW: i32 = 1;
    const ACL_EXTENDED_DENY: i32 = 2;
    const METADATA_ONLY: u64 = (1 << 7) | (1 << 11) | (1 << 20); // readattr, readsecurity, synchronize

    unsafe extern "C" {
        fn acl_get_fd_np(fd: i32, acl_type: i32) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, which: i32, entry: *mut *mut c_void) -> i32;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut i32) -> i32;
        fn acl_get_permset_mask_np(entry: *mut c_void, mask: *mut u64) -> i32;
        fn acl_free(acl: *mut c_void) -> i32;
    }

    struct Acl(*mut c_void);
    impl Drop for Acl {
        fn drop(&mut self) {
            unsafe { acl_free(self.0) };
        }
    }

    impl Acl {
        fn entry(&self, which: i32) -> io::Result<*mut c_void> {
            let mut entry = ptr::null_mut();
            if unsafe { acl_get_entry(self.0, which, &mut entry) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(entry)
        }
    }

    pub(super) fn check_acl(file: &File) -> io::Result<()> {
        let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
        if acl.is_null() {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTSUP) => Ok(()),
                _ => Err(error),
            };
        }
        let acl = Acl(acl);
        let last = acl.entry(ACL_LAST_ENTRY)?;
        let mut entry = acl.entry(ACL_FIRST_ENTRY)?;
        loop {
            let mut tag = 0;
            if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 {
                return Err(io::Error::last_os_error());
            }
            if tag != ACL_EXTENDED_DENY {
                let mut rights = 0;
                if unsafe { acl_get_permset_mask_np(entry, &mut rights) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                if tag != ACL_EXTENDED_ALLOW || rights & !METADATA_ONLY != 0 {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
            }
            if entry == last {
                return Ok(());
            }
            entry = acl.entry(ACL_NEXT_ENTRY)?;
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{
        fs::{DirBuilder, OpenOptions},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        process::Command,
    };

    #[test]
    fn inherited_darwin_acls_are_checked_on_held_directories_and_files() {
        for (entries, private) in [
            (vec!["deny chown"], true),
            (vec!["deny chown", "allow readattr"], true),
            (vec!["allow read"], false),
            (vec!["deny chown", "allow write"], false),
            (vec!["allow writesecurity"], false),
        ] {
            let parent = tempfile::tempdir().unwrap();
            for entry in &entries {
                let ace = format!("everyone {entry},file_inherit,directory_inherit");
                assert!(
                    Command::new("/bin/chmod")
                        .arg("+a")
                        .arg(ace)
                        .arg(parent.path())
                        .status()
                        .unwrap()
                        .success()
                );
            }
            let dir = parent.path().join("stage");
            DirBuilder::new().mode(0o700).create(&dir).unwrap();
            let file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(dir.join("data"))
                .unwrap();
            for held in [File::open(&dir).unwrap(), file] {
                let result = check_private(&held);
                if private {
                    result.unwrap();
                } else {
                    assert_eq!(
                        result.unwrap_err().kind(),
                        io::ErrorKind::PermissionDenied,
                        "{entries:?}"
                    );
                }
            }
        }
    }
}
