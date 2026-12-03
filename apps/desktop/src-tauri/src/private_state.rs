pub(crate) mod clock;
#[cfg(windows)]
mod windows_acl;
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::Path,
};
pub(crate) fn private_dir(path: &Path) -> std::io::Result<()> {
    let mut options = fs::DirBuilder::new();
    options.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        options.mode(0o700);
    }
    options.create(path)?;
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(std::io::Error::other("Private state path is unavailable."));
    }
    Ok(())
}
pub(crate) fn private_file(path: &Path) -> std::io::Result<()> {
    let mut options = File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Err(e) = options.open(path)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(std::io::Error::other("Private state path is unavailable."));
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(std::io::Error::other("Private state path is unavailable."));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(std::io::Error::other("Private state path is unavailable."));
        }
    }
    Ok(())
}

type StoreResult<T> = Result<T, String>;
const STORE_UNAVAILABLE: &str = "The private application authority store is unavailable.";

/// Check an existing private directory without modifying its ownership or permissions.
pub(crate) fn check_output_dir(path: &Path) -> StoreResult<()> {
    const PRIVATE: &str = "Choose a directory owned by your account with private access.";
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(PRIVATE.into());
    }
    let absolute = path.canonicalize().map_err(|_| PRIVATE)?;
    let directory = absolute.as_path();
    #[cfg(windows)]
    windows_acl::check(directory, true)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let uid = unsafe { libc::geteuid() };
        // An untrusted ancestor must not be able to replace this directory.
        // Sticky system temporary directories preserve ownership of existing entries.
        for path in directory.ancestors().skip(1) {
            let info = std::fs::symlink_metadata(path).map_err(|_| PRIVATE)?;
            if (info.uid() != uid && info.uid() != 0)
                || (info.mode() & 0o022 != 0 && info.mode() & 0o1000 == 0)
            {
                return Err(PRIVATE.into());
            }
        }
        let meta = std::fs::symlink_metadata(directory).map_err(|_| PRIVATE)?;
        if meta.permissions().mode() & 0o077 != 0 || meta.uid() != uid {
            return Err(PRIVATE.into());
        }
    }
    Ok(())
}

/// The exclusive lock that makes one desktop process the owner of a private store.
pub(crate) struct Ownership(File);
impl Drop for Ownership {
    fn drop(&mut self) {
        // Closing the handle is not enough: a child process started at that moment holds a
        // copy of it until it replaces its image, and would keep the lock for that long.
        let _ = self.0.unlock();
    }
}

/// One desktop process owns the journal and its recovery transitions for its lifetime.
pub(crate) fn open_authority_store(
    directory: &Path,
    db_name: &str,
) -> StoreResult<(rusqlite::Connection, Ownership)> {
    private_dir(directory).map_err(|_| STORE_UNAVAILABLE)?;
    let directory = directory.canonicalize().map_err(|_| STORE_UNAVAILABLE)?;
    check_output_dir(&directory).map_err(|_| STORE_UNAVAILABLE)?;
    // Exclude other live desktop instances before doing startup recovery.
    let lock_path = directory.join("authority.lock");
    private_file(&lock_path).map_err(|_| STORE_UNAVAILABLE)?;
    #[cfg(windows)]
    windows_acl::check(&lock_path, true)?;
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|_| STORE_UNAVAILABLE)?;
    lock.try_lock()
        .map_err(|_| "Another DataStratum instance owns this private authority store.")?;
    let lock = Ownership(lock);
    let path = directory.join(db_name);
    private_file(&path).map_err(|_| STORE_UNAVAILABLE)?;
    #[cfg(windows)]
    windows_acl::check(&path, true)?;
    let db = rusqlite::Connection::open(path).map_err(|_| STORE_UNAVAILABLE)?;
    Ok((db, lock))
}

#[cfg(all(test, unix))]
#[test]
fn ownership_is_released_while_a_duplicate_description_is_still_open() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let (db, owner) = open_authority_store(&store, "probe.sqlite").unwrap();
    let inherited = owner.0.try_clone().unwrap();
    assert!(open_authority_store(&store, "probe.sqlite").is_err());
    drop(db);
    drop(owner);
    assert!(open_authority_store(&store, "probe.sqlite").is_ok());
    drop(inherited);
}
