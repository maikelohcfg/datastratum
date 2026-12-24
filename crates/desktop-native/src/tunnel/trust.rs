//! OpenSSH reopens this pathname on each connection, including cancellation.
#[cfg(any(unix, test))]
use std::fs;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

pub(super) struct HostKeyFile {
    file: NamedTempFile,
    directory: TempDir,
}

fn unsafe_location() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The SSH pin needs a trusted temporary directory.",
    )
}

pub(super) fn create(pinned: &str) -> io::Result<HostKeyFile> {
    create_in(&std::env::temp_dir(), pinned)
}

fn create_in(parent: &Path, pinned: &str) -> io::Result<HostKeyFile> {
    datastratum_profiles::fingerprint(pinned)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid pinned SSH host key."))?;
    let parent = trusted_parent(parent)?;
    // OpenSSH parses this pathname as a configuration argument, including
    // environment expansion. Preserve the exact name that was validated.
    let name = parent.to_str().ok_or_else(unsafe_location)?;
    if name.chars().any(char::is_control)
        || name.contains(['$', '"'])
        || (cfg!(unix) && name.contains('\\'))
    {
        return Err(unsafe_location());
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix("datastratum-ssh-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let directory = builder.tempdir_in(&parent)?;
    trusted_parent(directory.path())?;
    #[cfg(unix)]
    let mut file = NamedTempFile::new_in(directory.path())?;
    #[cfg(windows)]
    let mut file = tempfile::Builder::new().make_in(directory.path(), |p| {
        datastratum_workspace::windows_acl::create_private_file(p, false)
    })?;
    writeln!(file, "datastratum-verified-bastion {pinned}")?;
    file.flush()?;
    let pin = HostKeyFile { file, directory };
    pin.path()?;
    Ok(pin)
}

impl HostKeyFile {
    pub(super) fn path(&self) -> io::Result<&Path> {
        let path = self.file.path();
        if trusted_parent(self.directory.path())? != self.directory.path() {
            return Err(unsafe_location());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let entry = fs::symlink_metadata(path)?;
            let held = self.file.as_file().metadata()?;
            if !entry.is_file()
                || entry.dev() != held.dev()
                || entry.ino() != held.ino()
                || entry.mode() & 0o077 != 0
                || entry.uid() != unsafe { libc::geteuid() }
            {
                return Err(unsafe_location());
            }
            #[cfg(target_os = "macos")]
            check_acl(path)?;
        }
        #[cfg(windows)]
        datastratum_workspace::windows_acl::check(path, true).map_err(|_| unsafe_location())?;
        Ok(path)
    }
}

#[cfg(windows)]
fn trusted_parent(path: &Path) -> io::Result<PathBuf> {
    use datastratum_workspace::windows_acl;
    let path = std::path::absolute(path)?;
    windows_acl::check_private_file_directory(&path).map_err(|_| unsafe_location())?;
    Ok(path)
}

#[cfg(unix)]
fn trusted_parent(path: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let parent = path.canonicalize()?;
    let uid = unsafe { libc::geteuid() };
    for ancestor in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let m = fs::symlink_metadata(ancestor)?;
        if !m.is_dir()
            || (m.uid() != 0 && m.uid() != uid)
            || (m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0)
        {
            return Err(unsafe_location());
        }
        #[cfg(target_os = "macos")]
        check_acl(ancestor)?;
    }
    Ok(parent)
}

// Darwin extended allow entries can authorize writes independently of POSIX mode bits.
#[cfg(target_os = "macos")]
fn check_acl(path: &Path) -> io::Result<()> {
    use std::{
        ffi::{CString, c_int, c_void},
        os::unix::ffi::OsStrExt,
        ptr,
    };
    unsafe extern "C" {
        fn acl_get_file(path: *const libc::c_char, kind: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, index: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
        fn acl_get_permset_mask_np(entry: *mut c_void, mask: *mut u64) -> c_int;
        fn acl_free(acl: *mut c_void) -> c_int;
    }
    let path = CString::new(path.as_os_str().as_bytes())?;
    // sys/acl.h: ACL_TYPE_EXTENDED, ACL_FIRST_ENTRY, ACL_NEXT_ENTRY, ACL_EXTENDED_DENY.
    let acl = unsafe { acl_get_file(path.as_ptr(), 0x100) };
    if acl.is_null() {
        let err = io::Error::last_os_error();
        return if err.kind() == io::ErrorKind::NotFound {
            Ok(())
        } else {
            Err(err)
        };
    }
    let mut index = 0;
    let result = loop {
        let mut entry = ptr::null_mut();
        if unsafe { acl_get_entry(acl, index, &mut entry) } != 0 {
            let err = io::Error::last_os_error();
            break if err.raw_os_error() == Some(libc::EINVAL) {
                Ok(())
            } else {
                Err(err)
            };
        }
        index = -1;
        let (mut tag, mut mask) = (0, 0);
        if unsafe { acl_get_tag_type(entry, &mut tag) } != 0
            || unsafe { acl_get_permset_mask_np(entry, &mut mask) } != 0
        {
            break Err(unsafe_location());
        }
        // Read, execute, inspect attributes / security and synchronize are harmless.
        const READ_ONLY: u64 = (1 << 1) | (1 << 3) | (1 << 7) | (1 << 9) | (1 << 11) | (1 << 20);
        if tag != 2 && mask & !READ_ONLY != 0 {
            break Err(unsafe_location());
        }
    };
    unsafe { acl_free(acl) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f";

    #[test]
    fn pinned_key_survives_repeated_opens_and_is_removed_with_the_route() {
        let pin = create(KEY).unwrap();
        let path = pin.path().unwrap().to_owned();
        for _ in 0..2 {
            assert_eq!(
                fs::read_to_string(pin.path().unwrap()).unwrap(),
                format!("datastratum-verified-bastion {KEY}\n")
            );
        }
        drop(pin);
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_writable_scratch_ancestors_and_replaced_pin() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let private = root.path().join("private");
        fs::create_dir(&private).unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o777)).unwrap();
        assert!(create_in(&private, KEY).is_err());
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let pin = create_in(&private, KEY).unwrap();
        let path = pin.path().unwrap().to_owned();
        fs::rename(&path, path.with_extension("original")).unwrap();
        fs::write(&path, b"changed").unwrap();
        assert!(pin.path().is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn rejects_extended_acl_write_access_independently_of_mode_bits() {
        let root = tempfile::tempdir().unwrap();
        let changed = std::process::Command::new("/bin/chmod")
            .args(["+a", "everyone allow delete_child"])
            .arg(root.path())
            .status()
            .unwrap();
        assert!(changed.success());
        assert!(create_in(root.path(), KEY).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn rejects_inheritable_untrusted_permissions_before_creating_a_pin() {
        let root = tempfile::tempdir().unwrap();
        let icacls =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/icacls.exe");
        let changed = std::process::Command::new(icacls)
            .arg(root.path())
            .args(["/grant", "*S-1-1-0:(OI)(IO)M"])
            .status()
            .unwrap();
        assert!(changed.success());
        assert!(create_in(root.path(), KEY).is_err());
    }
}
