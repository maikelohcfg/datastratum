use datastratum_core::ExportFormat;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use uuid::Uuid;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn another_app_save_during_atomic_replacement_survives_the_exchange() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("orders.csv");
        fs::write(&path, b"first").unwrap();
        let dest = Destination::capture(&path, ExportFormat::Csv).unwrap();
        let id = Uuid::new_v4();
        let (mut file, partial) = dest.create(id).unwrap();
        file.write_all(b"export").unwrap();
        file.sync_all().unwrap();
        drop(file);
        let proof = dest.seal(id, &partial, 6, || Ok(())).unwrap();
        dest.check().unwrap();
        // This replacement falls between the worker's final check and the
        // operating-system call. It must stay accessible to the user.
        let edit = root.path().join("edit");
        fs::write(&edit, b"new version").unwrap();
        fs::rename(edit, &path).unwrap();
        install(&dest.partial(id), &path, Some(&dest.displaced(id))).unwrap();
        assert!(dest.confirm(id, &proof).is_err());
        assert_eq!(fs::read(dest.displaced(id)).unwrap(), b"new version");
        assert_eq!(fs::read(path).unwrap(), b"export");
    }
}

const CHANGED: &str = "The selected file or its folder changed. Choose the destination again.";
const FILE_ERROR: &str =
    "The export file could not be accessed. Check the folder permissions and available space.";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileId {
    device: u64,
    index: u64,
    birth: Option<SystemTime>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    id: FileId,
    length: u64,
    modified: SystemTime,
}

#[cfg(unix)]
fn identity(_file: &File, meta: &Metadata) -> io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    Ok(FileId {
        device: meta.dev(),
        index: meta.ino(),
        birth: meta.created().ok(),
    })
}

#[cfg(windows)]
fn identity(file: &File, _meta: &Metadata) -> io::Result<FileId> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileId {
        device: u64::from(info.dwVolumeSerialNumber),
        index: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        // ReplaceFileW retains the destination's creation time. The native
        // volume and file index identify the replacement across publication.
        birth: None,
    })
}

fn stamp(file: &File) -> io::Result<Stamp> {
    let meta = file.metadata()?;
    Ok(Stamp {
        id: identity(file, &meta)?,
        length: meta.len(),
        modified: meta.modified()?,
    })
}

#[cfg(unix)]
pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true).mode(0o600);
    options.open(path)
}

#[cfg(windows)]
pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    datastratum_workspace::windows_acl::create_private_file(path, false)
}

fn open_existing(path: &Path, directory: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            libc::O_NOFOLLOW | libc::O_NONBLOCK | if directory { libc::O_DIRECTORY } else { 0 },
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        if fs::symlink_metadata(path)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other(CHANGED));
        }
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(io::Error::other(CHANGED));
    }
    Ok(file)
}

fn observed(path: &Path) -> Result<Option<Stamp>, String> {
    match open_existing(path, false) {
        Ok(file) => stamp(&file).map(Some).map_err(|_| FILE_ERROR.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(CHANGED.into()),
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Destination {
    path: PathBuf,
    directory_id: FileId,
    original: Option<Stamp>,
}

impl Destination {
    /// Only the native Save As handler supplies this path, after OS replacement confirmation.
    pub fn capture(path: &Path, format: ExportFormat) -> Result<Self, String> {
        let name = path
            .file_name()
            .and_then(|x| x.to_str())
            .ok_or("Choose a valid filename.")?;
        if !path.is_absolute()
            || !path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case(format.extension()))
        {
            return Err(format!(
                "Choose a filename ending in .{}.",
                format.extension()
            ));
        }
        let parent = path
            .parent()
            .ok_or(FILE_ERROR)?
            .canonicalize()
            .map_err(|_| FILE_ERROR)?;
        let path = parent.join(name);
        path.to_str()
            .ok_or("Choose a destination with a Unicode path.")?;
        let dir = open_existing(&parent, true).map_err(|_| FILE_ERROR)?;
        let directory_id =
            identity(&dir, &dir.metadata().map_err(|_| FILE_ERROR)?).map_err(|_| FILE_ERROR)?;
        let original = observed(&path)?;
        Ok(Self {
            path,
            directory_id,
            original,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serialize equivalent names in a single directory across APFS, NTFS,
    /// case-folded Linux directories and mounted network filesystems.
    pub(crate) fn overlaps(&self, other: &Self) -> bool {
        use caseless::Caseless;
        if self.directory_id != other.directory_id {
            return false;
        }
        if let (Some(a), Some(b)) = (&self.original, &other.original)
            && a.id == b.id
        {
            return true;
        }
        let name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let other_name = other
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        name.chars().canonical_caseless_match(other_name.chars())
    }

    fn directory(&self) -> Result<File, String> {
        let dir = open_existing(self.path.parent().ok_or(CHANGED)?, true).map_err(|_| CHANGED)?;
        if identity(&dir, &dir.metadata().map_err(|_| CHANGED)?).map_err(|_| CHANGED)?
            != self.directory_id
        {
            return Err(CHANGED.into());
        }
        Ok(dir)
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        self.directory()?;
        if observed(&self.path)? != self.original {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    fn partial(&self, id: Uuid) -> PathBuf {
        self.path
            .with_file_name(format!(".datastratum-{id}.partial"))
    }

    #[cfg(unix)]
    fn displaced(&self, id: Uuid) -> PathBuf {
        self.partial(id)
    }

    #[cfg(windows)]
    fn displaced(&self, id: Uuid) -> PathBuf {
        self.path
            .with_file_name(format!(".datastratum-{id}.previous"))
    }

    pub(crate) fn create(&self, id: Uuid) -> Result<(File, Partial), String> {
        self.check()?;
        let file = private_file(&self.partial(id))
            .map_err(|_| "Could not create the private temporary export file.")?;
        let file_id = stamp(&file).map_err(|_| FILE_ERROR)?.id;
        Ok((file, Partial(file_id)))
    }

    pub(crate) fn identify(&self, id: Uuid, partial: Option<&Partial>) -> Result<bool, String> {
        self.directory()?;
        match observed(&self.partial(id))? {
            None => Ok(false),
            Some(actual) if partial.is_some_and(|p| p.0 == actual.id) => Ok(true),
            _ => Err("The temporary file has a different identity. It was left in place.".into()),
        }
    }

    pub(crate) fn remove(&self, id: Uuid, partial: Option<&Partial>) -> Result<(), String> {
        if self.identify(id, partial)? {
            fs::remove_file(self.partial(id))
                .map_err(|_| "The private temporary file could not be removed.")?;
        }
        Ok(())
    }

    pub(crate) fn seal(
        &self,
        id: Uuid,
        partial: &Partial,
        bytes: u64,
        check: impl FnMut() -> Result<(), String>,
    ) -> Result<Proof, String> {
        self.check()?;
        let file = open_existing(&self.partial(id), false).map_err(|_| FILE_ERROR)?;
        let before = stamp(&file).map_err(|_| FILE_ERROR)?;
        if before.id != partial.0 || before.length != bytes {
            return Err(CHANGED.into());
        }
        // The writer calls sync_all before releasing its own handle.
        let digest = hash(&file, check)?;
        if stamp(&file).map_err(|_| FILE_ERROR)? != before {
            return Err(CHANGED.into());
        }
        Ok(Proof {
            stamp: before,
            digest,
        })
    }

    pub(crate) fn install(&self, id: Uuid, proof: &Proof) -> Result<(), String> {
        self.check()?;
        let temporary = self.partial(id);
        if observed(&temporary)?.as_ref() != Some(&proof.stamp) {
            return Err(CHANGED.into());
        }
        let displaced = self.original.as_ref().map(|_| self.displaced(id));
        #[cfg(windows)]
        if let Some(backup) = &displaced
            && observed(backup)?.is_some()
        {
            return Err(CHANGED.into());
        }
        install(&temporary, &self.path, displaced.as_deref()).map_err(
            |_| "The operating system could not publish the file at the selected destination.",
        )?;
        Ok(())
    }

    pub(crate) fn confirm(&self, id: Uuid, proof: &Proof) -> Result<bool, String> {
        let dir = self.directory()?;
        let file = match open_existing(&self.path, false) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(FILE_ERROR.into()),
        };
        if stamp(&file).map_err(|_| FILE_ERROR)? != proof.stamp {
            return Ok(false);
        }
        if hash(&file, || Ok(()))? != proof.digest {
            return Ok(false);
        }
        if observed(&self.path)?.as_ref() != Some(&proof.stamp) {
            return Ok(false);
        }
        // Exchange preserves the previous entry even when another application
        // changes it in the interval between our final check and the OS call.
        // Only retire the exact version that the user confirmed in Save As.
        if let Some(original) = &self.original {
            let previous = self.displaced(id);
            match observed(&previous) {
                Ok(None) => {}
                Ok(Some(found)) if &found == original => {
                    fs::remove_file(&previous).map_err(
                        |_| "The previous file could not be retired. Check the local files again.",
                    )?;
                }
                _ => {
                    return Err(format!(
                        "Another program changed the file during replacement. The displaced entry was preserved at {}.",
                        previous.display()
                    ));
                }
            }
        }
        #[cfg(unix)]
        dir.sync_all()
            .map_err(|_| "The filesystem did not confirm the published directory entry.")?;
        #[cfg(windows)]
        drop(dir);
        Ok(true)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Partial(FileId);

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Proof {
    stamp: Stamp,
    digest: [u8; 32],
}

fn hash(
    mut file: &File,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<[u8; 32], String> {
    let mut state = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut checkpoint = std::time::Instant::now();
    loop {
        if checkpoint.elapsed() >= std::time::Duration::from_millis(125) {
            check()?;
            checkpoint = std::time::Instant::now();
        }
        let read = file.read(&mut buffer).map_err(|_| FILE_ERROR)?;
        if read == 0 {
            return Ok(state.finalize().into());
        }
        state.update(&buffer[..read]);
    }
}

#[cfg(unix)]
fn install(from: &Path, to: &Path, displaced: Option<&Path>) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    let result = unsafe {
        libc::renamex_np(
            from.as_ptr(),
            to.as_ptr(),
            if displaced.is_some() {
                libc::RENAME_SWAP
            } else {
                libc::RENAME_EXCL
            },
        )
    };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            if displaced.is_some() {
                libc::RENAME_EXCHANGE
            } else {
                libc::RENAME_NOREPLACE
            },
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn install(from: &Path, to: &Path, displaced: Option<&Path>) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW,
    };
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let (source, target) = (wide(from), wide(to));
    let ok = if let Some(previous) = displaced {
        unsafe {
            ReplaceFileW(
                target.as_ptr(),
                source.as_ptr(),
                wide(previous).as_ptr(),
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        }
    } else {
        unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), MOVEFILE_WRITE_THROUGH) }
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
