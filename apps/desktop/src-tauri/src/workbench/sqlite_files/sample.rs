use super::{error, from_driver, unavailable};
use crate::private_state::check_output_dir;
use datastratum_core::{SqliteFileError, SqliteFileErrorKind as Kind};
use datastratum_sqlite as driver;
use datastratum_workspace::Folder;
use rusqlite::{Connection, MAIN_DB};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};

const FILE: &str = "shop.sqlite";
const SEED: &str = r#"
PRAGMA foreign_keys=ON;
BEGIN;
CREATE TABLE customers (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  email TEXT NOT NULL UNIQUE,
  city TEXT NOT NULL
) STRICT;
CREATE TABLE products (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  category TEXT NOT NULL,
  price_cents INTEGER NOT NULL CHECK (price_cents >= 0)
) STRICT;
CREATE TABLE orders (
  id INTEGER PRIMARY KEY,
  customer_id INTEGER NOT NULL REFERENCES customers(id),
  status TEXT NOT NULL CHECK (status IN ('Shipped', 'Processing', 'Pending', 'Cancelled')),
  ordered_on TEXT NOT NULL
) STRICT;
CREATE TABLE order_items (
  id INTEGER PRIMARY KEY,
  order_id INTEGER NOT NULL REFERENCES orders(id),
  product_id INTEGER NOT NULL REFERENCES products(id),
  quantity INTEGER NOT NULL CHECK (quantity > 0),
  unit_price_cents INTEGER NOT NULL CHECK (unit_price_cents >= 0)
) STRICT;
CREATE INDEX orders_customer ON orders(customer_id);
CREATE INDEX order_items_order ON order_items(order_id);
CREATE INDEX order_items_product ON order_items(product_id);
INSERT INTO customers VALUES
  (1, 'Maya Chen', 'maya.chen@example.test', 'Portland'),
  (2, 'Jules Rivera', 'jules.rivera@example.test', 'Chicago'),
  (3, 'Owen Patel', 'owen.patel@example.test', 'Austin'),
  (4, 'Nia Brooks', 'nia.brooks@example.test', 'Boston'),
  (5, 'Alex Novak', 'alex.novak@example.test', 'Seattle');
INSERT INTO products VALUES
  (1, 'Stoneware mug', 'Kitchen', 1800),
  (2, 'Linen tea towel', 'Kitchen', 1200),
  (3, 'Grid notebook', 'Stationery', 950),
  (4, 'Desk planter', 'Home', 2400),
  (5, 'Cotton tote', 'Accessories', 1500),
  (6, 'Brass bookmark', 'Stationery', 800);
INSERT INTO orders VALUES
  (101, 1, 'Shipped', '2026-11-25'),
  (102, 2, 'Processing', '2026-11-27'),
  (103, 3, 'Shipped', '2026-11-28'),
  (104, 4, 'Cancelled', '2026-12-01'),
  (105, 1, 'Pending', '2026-12-04'),
  (106, 5, 'Processing', '2026-12-06');
INSERT INTO order_items VALUES
  (1, 101, 1, 2, 1800), (2, 101, 2, 1, 1200),
  (3, 102, 3, 3, 950), (4, 102, 6, 1, 800),
  (5, 103, 4, 1, 2400), (6, 104, 5, 1, 1500),
  (7, 105, 5, 2, 1500), (8, 105, 6, 2, 800),
  (9, 106, 2, 2, 1200), (10, 106, 3, 1, 950);
COMMIT;
"#;

pub(super) struct Storage {
    folder: Folder,
    identity: Option<[u8; 24]>,
    rollback: bool,
}

pub(super) fn open(private: &Path) -> Result<(driver::Session, Storage), SqliteFileError> {
    let mut memory = Connection::open_in_memory().map_err(|_| unavailable())?;
    memory.execute_batch(SEED).map_err(|_| unavailable())?;
    let image = memory.serialize(MAIN_DB).map_err(|_| unavailable())?;
    install(&std::env::temp_dir(), private, |file| {
        file.write_all(&image)?;
        file.sync_all()
    })
}

fn install(
    temporary_root: &Path,
    private: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> Result<(driver::Session, Storage), SqliteFileError> {
    let private = std::path::absolute(private).map_err(|_| unavailable())?;
    // A guarded directory owns cleanup. A generic TempDir would recursively delete
    // unfamiliar entries, including files that appeared after creation.
    let mut temporary = tempfile::Builder::new();
    temporary
        .prefix("datastratum-sample-")
        .disable_cleanup(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary.permissions(fs::Permissions::from_mode(0o700));
    }
    let private_folder = || {
        error(
            Kind::Permission,
            "The sample needs a private temporary folder. Check access to your temporary files.",
        )
    };
    let directory = temporary
        .tempdir_in(temporary_root)
        .map_err(|cause| match cause.kind() {
            io::ErrorKind::PermissionDenied => private_folder(),
            _ => unavailable(),
        })?;
    let folder = Folder::open(directory.path()).map_err(|_| unavailable())?;
    let mut storage = Storage {
        folder,
        identity: None,
        rollback: true,
    };
    check_output_dir(storage.folder.path()).map_err(|_| private_folder())?;
    #[cfg(windows)]
    datastratum_workspace::windows_acl::check_private_file_directory(storage.folder.path())
        .map_err(|_| private_folder())?;
    let parent = storage
        .folder
        .clone_directory_handle()
        .map_err(|_| unavailable())?;
    #[cfg(unix)]
    datastratum_workspace::unix_permissions::check_private(&parent).map_err(|_| unavailable())?;
    let mut reserved = native::create(&parent).map_err(|_| unavailable())?;
    let identity = native::identity(&reserved).map_err(|_| unavailable())?;
    storage.identity = Some(identity);
    #[cfg(unix)]
    datastratum_workspace::unix_permissions::check_private(&reserved).map_err(|_| unavailable())?;
    write(&mut reserved).map_err(|_| unavailable())?;
    drop(reserved);
    let path = storage.folder.path().join(FILE);
    let selection =
        driver::Selection::capture(&path, &private, driver::Intent::Open).map_err(from_driver)?;
    let file = selection
        .open(driver::Access::ReadWrite)
        .map_err(from_driver)?;
    if file.movement().map_err(|_| unavailable())?.file_identity() != identity {
        return Err(unavailable());
    }
    Ok((file, storage))
}

impl Storage {
    pub(super) fn admitted(&mut self) {
        self.rollback = false;
    }

    pub(super) fn clean(mut self) -> Result<(), SqliteFileError> {
        self.rollback = false;
        let failed = || {
            error(
                Kind::Unavailable,
                "The temporary sample file could not be removed safely.",
            )
        };
        self.remove_owned().map_err(|_| failed())
    }

    fn remove_owned(&self) -> io::Result<()> {
        let parent = self
            .folder
            .clone_directory_handle()
            .map_err(io::Error::other)?;
        if let Some(identity) = self.identity {
            native::remove(&parent, self.folder.path(), identity)?;
        }
        drop(parent);
        self.folder.is_current().map_err(io::Error::other)?;
        fs::remove_dir(self.folder.path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_sample_installation_removes_its_partial_image_and_directory() {
        let temporary = tempfile::tempdir().unwrap();
        let private = tempfile::tempdir().unwrap();
        assert!(
            install(temporary.path(), private.path(), |file| {
                file.write_all(b"partial image")?;
                Err(io::Error::other("test write failure"))
            })
            .is_err()
        );
        assert_eq!(fs::read_dir(temporary.path()).unwrap().count(), 0);

        // Fail after I/O succeeds and the driver rejects the protected location.
        assert!(
            install(temporary.path(), temporary.path(), |file| {
                file.write_all(b"complete but protected image")
            })
            .is_err()
        );
        assert_eq!(fs::read_dir(temporary.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn sample_rollback_leaves_replaced_and_unrelated_files_untouched() {
        let temporary = tempfile::tempdir().unwrap();
        let private = tempfile::tempdir().unwrap();
        let owned = temporary.path().join("moved.sqlite");
        let mut replacement = None;
        assert!(
            install(temporary.path(), private.path(), |file| {
                file.write_all(b"sample bytes")?;
                let directory = fs::read_dir(temporary.path())?.next().unwrap()?.path();
                let path = directory.join(FILE);
                fs::rename(&path, &owned)?;
                fs::write(&path, b"unrelated replacement")?;
                replacement = Some(path);
                Err(io::Error::other("test write failure after replacement"))
            })
            .is_err()
        );
        assert_eq!(
            fs::read(replacement.unwrap()).unwrap(),
            b"unrelated replacement"
        );
        assert_eq!(fs::read(owned).unwrap(), b"sample bytes");
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        if self.rollback {
            let _ = self.remove_owned();
        }
    }
}

fn identity_bytes(device: u64, index: u128) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&device.to_be_bytes());
    bytes[8..].copy_from_slice(&index.to_be_bytes());
    bytes
}

#[cfg(unix)]
mod native {
    use super::*;
    use std::os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    };

    pub(super) fn create(parent: &File) -> io::Result<File> {
        // The descriptor is the verified directory, and the leaf is a constant.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                c"shop.sqlite".as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub(super) fn identity(file: &File) -> io::Result<[u8; 24]> {
        let metadata = file.metadata()?;
        Ok(identity_bytes(metadata.dev(), u128::from(metadata.ino())))
    }

    pub(super) fn remove(parent: &File, _directory: &Path, expected: [u8; 24]) -> io::Result<()> {
        let leaf = c"shop.sqlite".as_ptr();
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                leaf,
                libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.nlink() != 1
            || identity_bytes(metadata.dev(), u128::from(metadata.ino())) != expected
        {
            return Err(io::Error::other("The sample file changed."));
        }
        if unsafe { libc::unlinkat(parent.as_raw_fd(), leaf, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FileDispositionInfo,
        FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        SetFileInformationByHandle,
    };

    pub(super) fn create(parent: &File) -> io::Result<File> {
        datastratum_workspace::windows_acl::create_private_file_at(parent, Path::new(FILE), false)
    }

    pub(super) fn identity(file: &File) -> io::Result<[u8; 24]> {
        let handle = file.as_raw_handle();
        let mut info = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
        if unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                info.as_mut_ptr().cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        } != 0
        {
            let info = unsafe { info.assume_init() };
            return Ok(identity_bytes(
                info.VolumeSerialNumber,
                u128::from_le_bytes(info.FileId.Identifier),
            ));
        }
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        if unsafe { GetFileInformationByHandle(handle, info.as_mut_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let info = unsafe { info.assume_init() };
        Ok(identity_bytes(
            u64::from(info.dwVolumeSerialNumber),
            (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow),
        ))
    }

    pub(super) fn remove(_parent: &File, directory: &Path, expected: [u8; 24]) -> io::Result<()> {
        let path = directory.join(FILE);
        let file = File::options()
            .access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || identity(&file)? != expected
        {
            return Err(io::Error::other("The sample file changed."));
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_ref(&disposition).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
