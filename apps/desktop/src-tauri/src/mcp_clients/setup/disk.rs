//! Handle-relative, no-follow configuration access. A preview holds only the
//! file stamp and hash. The original text stays in its native worker.
use super::{MAX_FILE, REFUSED, STALE, new_id};
use cap_primitives::{ambient_authority, fs as cap};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::File,
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

type Result<T> = std::result::Result<T, &'static str>;
const IO: &str = "The assistant configuration cannot be opened safely. Use manual setup.";
const SIZE: &str = "The assistant configuration exceeds the supported file size.";
const UNCERTAIN: &str = "The change was published, but its final state could not be confirmed. Check the assistant’s settings.";

#[derive(Debug, PartialEq, Eq)]
struct Identity {
    volume: u64,
    file: u64,
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    identity: Identity,
    created: Option<SystemTime>,
    modified: SystemTime,
    change: (i64, i64),
    size: u64,
    protection: u32,
}

#[derive(Debug, PartialEq, Eq)]
struct FileSnapshot {
    stamp: Stamp,
    digest: [u8; 32],
}

impl FileSnapshot {
    fn matches_after_publication(&self, expected: &Self) -> bool {
        // Rename and link operations can change ctime without changing the file.
        self.stamp.identity == expected.stamp.identity
            && self.stamp.created == expected.stamp.created
            && self.stamp.modified == expected.stamp.modified
            && self.stamp.size == expected.stamp.size
            && self.stamp.protection == expected.stamp.protection
            && self.digest == expected.digest
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    directory: Identity,
    missing: Vec<OsString>,
    file: Option<FileSnapshot>,
}

impl Snapshot {
    pub(super) fn can_publish(&self) -> bool {
        self.file.is_none() || cfg!(any(target_os = "macos", target_os = "linux"))
    }
}

pub(super) struct Config {
    pub(super) snapshot: Snapshot,
    pub(super) content: Option<String>,
}

struct Directory {
    file: File,
    path: PathBuf,
    missing: Vec<OsString>,
}

#[cfg(unix)]
fn inspect_directory(file: &File) -> Result<Identity> {
    use std::os::unix::fs::MetadataExt;
    let info = file.metadata().map_err(|_| IO)?;
    let user = unsafe { libc::geteuid() };
    if !info.is_dir()
        || info.uid() != 0 && info.uid() != user
        || info.mode() & 0o022 != 0 && info.mode() & 0o1000 == 0
    {
        return Err(IO);
    }
    Ok(Identity {
        volume: info.dev(),
        file: info.ino(),
    })
}

#[cfg(windows)]
fn inspect_directory(file: &File) -> Result<Identity> {
    use cap::_WindowsByHandle;
    let info = cap::Metadata::from_file(file).map_err(|_| IO)?;
    if !info.is_dir() || info.file_attributes() & 0x400 != 0 {
        return Err(IO);
    }
    Ok(Identity {
        volume: u64::from(info.volume_serial_number().ok_or(IO)?),
        file: info.file_index().ok_or(IO)?,
    })
}

#[cfg(unix)]
fn private_parent(directory: &Directory) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let info = directory.file.metadata().map_err(|_| IO)?;
    if info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o022 != 0 {
        return Err(IO);
    }
    Ok(())
}

#[cfg(windows)]
fn private_parent(directory: &Directory) -> Result<()> {
    datastratum_workspace::windows_acl::check(&directory.path, true).map_err(|_| IO)
}

fn locate(path: &Path) -> Result<Directory> {
    let parent = path.parent().ok_or(REFUSED)?;
    let mut components = parent.components().peekable();
    let mut root = PathBuf::new();
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(IO);
        };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return Err(IO);
        }
        root.push(prefix.as_os_str());
    }
    let Some(Component::RootDir) = components.next() else {
        return Err(IO);
    };
    root.push(Component::RootDir.as_os_str());
    let file = cap::open_ambient_dir(&root, ambient_authority()).map_err(|_| IO)?;
    let mut directory = Directory {
        file,
        path: root,
        missing: Vec::new(),
    };
    inspect_directory(&directory.file)?;
    for component in components {
        let Component::Normal(name) = component else {
            return Err(IO);
        };
        if !directory.missing.is_empty() {
            directory.missing.push(name.into());
            continue;
        }
        match cap::stat(&directory.file, Path::new(name), cap::FollowSymlinks::No) {
            Ok(info) if info.is_dir() => {
                directory.file =
                    cap::open_dir_nofollow(&directory.file, Path::new(name)).map_err(|_| IO)?;
                inspect_directory(&directory.file)?;
                directory.path.push(name);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                directory.missing.push(name.into())
            }
            _ => return Err(IO),
        }
    }
    private_parent(&directory)?;
    Ok(directory)
}

#[cfg(unix)]
fn stamp(file: &File, _: &Path) -> Result<Stamp> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let info = file.metadata().map_err(|_| IO)?;
    let mode = info.permissions().mode();
    if !info.is_file()
        || info.nlink() != 1
        || info.uid() != unsafe { libc::geteuid() }
        || mode & 0o022 != 0
        || mode & 0o200 == 0
    {
        return Err(IO);
    }
    Ok(Stamp {
        identity: Identity {
            volume: info.dev(),
            file: info.ino(),
        },
        created: info.created().ok(),
        modified: info.modified().map_err(|_| IO)?,
        change: (info.ctime(), info.ctime_nsec()),
        size: info.len(),
        protection: mode,
    })
}

#[cfg(windows)]
fn stamp(file: &File, path: &Path) -> Result<Stamp> {
    use cap::_WindowsByHandle;
    let info = cap::Metadata::from_file(file).map_err(|_| IO)?;
    let attributes = info.file_attributes();
    if !info.is_file() || attributes & 0x401 != 0 || info.number_of_links() != Some(1) {
        return Err(IO);
    }
    datastratum_workspace::windows_acl::check(path, true).map_err(|_| IO)?;
    let basic = file.metadata().map_err(|_| IO)?;
    Ok(Stamp {
        identity: Identity {
            volume: u64::from(info.volume_serial_number().ok_or(IO)?),
            file: info.file_index().ok_or(IO)?,
        },
        created: basic.created().ok(),
        modified: basic.modified().map_err(|_| IO)?,
        change: (0, 0),
        size: info.len(),
        protection: attributes,
    })
}

fn read_file(directory: &Directory, name: &Path) -> Result<Option<(FileSnapshot, Vec<u8>)>> {
    if !directory.missing.is_empty() {
        return Ok(None);
    }
    match cap::stat(&directory.file, name, cap::FollowSymlinks::No) {
        Ok(info) if info.is_file() => (),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        _ => return Err(IO),
    }
    let mut options = cap::OpenOptions::new();
    options
        .read(true)
        ._cap_fs_ext_follow(cap::FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let mut file = cap::open(&directory.file, name, &options).map_err(|_| IO)?;
    let path = directory.path.join(name);
    let first = stamp(&file, &path)?;
    if first.size > MAX_FILE as u64 {
        return Err(SIZE);
    }
    let mut bytes = Vec::with_capacity(first.size as usize);
    (&mut file)
        .take(MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| IO)?;
    if bytes.len() > MAX_FILE {
        return Err(SIZE);
    }
    if first != stamp(&file, &path)? || first.size != bytes.len() as u64 {
        return Err(STALE);
    }
    #[cfg(unix)]
    {
        use cap::MetadataExt;
        let entry = cap::stat(&directory.file, name, cap::FollowSymlinks::No).map_err(|_| STALE)?;
        if !entry.is_file()
            || entry.dev() != first.identity.volume
            || entry.ino() != first.identity.file
            || (entry.ctime(), entry.ctime_nsec()) != first.change
        {
            return Err(STALE);
        }
    }
    let digest = Sha256::digest(&bytes).into();
    Ok(Some((
        FileSnapshot {
            stamp: first,
            digest,
        },
        bytes,
    )))
}

fn filename(path: &Path) -> Result<&Path> {
    Ok(Path::new(path.file_name().ok_or(IO)?))
}

pub(super) fn read(path: &Path) -> Result<Config> {
    let directory = locate(path)?;
    let (file, content) = match read_file(&directory, filename(path)?)? {
        Some((file, bytes)) => (
            Some(file),
            Some(String::from_utf8(bytes).map_err(|_| "The configuration must be UTF-8.")?),
        ),
        None => (None, None),
    };
    Ok(Config {
        snapshot: Snapshot {
            directory: inspect_directory(&directory.file)?,
            missing: directory.missing,
            file,
        },
        content,
    })
}

fn confirms_publication(
    path: &Path,
    directory: &Directory,
    expected: &FileSnapshot,
) -> Result<bool> {
    let current = locate(path)?;
    Ok(
        inspect_directory(&current.file)? == inspect_directory(&directory.file)?
            && read_file(&current, filename(path)?)?
                .is_some_and(|(file, _)| file.matches_after_publication(expected)),
    )
}

fn complete_directory(mut directory: Directory) -> Result<Directory> {
    #[allow(unused_mut)]
    let mut options = cap::DirOptions::new();
    #[cfg(unix)]
    {
        use cap::DirBuilderExt;
        options.mode(0o700);
    }
    for name in std::mem::take(&mut directory.missing) {
        // An existing component appearing after the preview requires a new review.
        cap::create_dir(&directory.file, Path::new(&name), &options).map_err(|_| STALE)?;
        directory.file =
            cap::open_dir_nofollow(&directory.file, Path::new(&name)).map_err(|_| IO)?;
        inspect_directory(&directory.file)?;
        directory.path.push(name);
        private_parent(&directory)?;
    }
    Ok(directory)
}

#[cfg(unix)]
fn private_temp(directory: &File, name: &Path) -> Result<File> {
    use cap::OpenOptionsExt;
    let mut options = cap::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    cap::open(directory, name, &options).map_err(|_| IO)
}

#[cfg(windows)]
fn private_temp(directory: &File, name: &Path) -> Result<File> {
    datastratum_workspace::windows_acl::create_private_file_at(directory, name, false)
        .map_err(|_| IO)
}

struct Temporary<'a> {
    directory: &'a File,
    name: PathBuf,
    clean_on_drop: bool,
}

#[cfg(unix)]
fn directory_sync_handle(directory: &File) -> Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    // On Linux the traversal handle may be O_PATH. Open a readable handle to
    // the same directory, without looking it up by its ambient path again.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(IO);
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        if self.clean_on_drop {
            let _ = cap::remove_file(self.directory, &self.name);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exchange(directory: &File, lhs: &Path, rhs: &Path) -> Result<()> {
    use std::{ffi::CString, io, os::fd::AsRawFd, os::unix::ffi::OsStrExt};
    let lhs = CString::new(lhs.as_os_str().as_bytes()).map_err(|_| IO)?;
    let rhs = CString::new(rhs.as_os_str().as_bytes()).map_err(|_| IO)?;
    let fd = directory.as_raw_fd();
    // Both names are relative to the same held directory. The kernel either
    // exchanges both names or leaves both entries in place.
    #[cfg(target_os = "macos")]
    let result =
        unsafe { libc::renameatx_np(fd, lhs.as_ptr(), fd, rhs.as_ptr(), libc::RENAME_SWAP) };
    #[cfg(target_os = "linux")]
    let result =
        unsafe { libc::renameat2(fd, lhs.as_ptr(), fd, rhs.as_ptr(), libc::RENAME_EXCHANGE) };
    if result == 0 {
        return Ok(());
    }
    match io::Error::last_os_error().kind() {
        ErrorKind::NotFound => Err(STALE),
        _ => Err(REFUSED),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn replace_existing(
    path: &Path,
    directory: &Directory,
    directory_sync: &File,
    temp: &mut Temporary<'_>,
    reviewed: &FileSnapshot,
    staged: &FileSnapshot,
) -> super::Result<()> {
    let name = filename(path)?;
    exchange(&directory.file, &temp.name, name)?;
    // From here this name may refer to the operator's previous configuration.
    // Keep it unless a verified exchange gives us a safe entry to remove.
    temp.clean_on_drop = false;
    let recovery = || {
        format!(
            "A concurrent configuration change could not be reconciled. Compare the configuration and the recovery entry {} in the same directory before retrying. Keep the recovery entry until the intended settings are restored.",
            temp.name.display()
        )
    };
    directory_sync.sync_all().map_err(|_| recovery())?;

    let observed = |name| {
        read_file(directory, name)
            .ok()
            .flatten()
            .map(|(file, _)| file)
    };
    let matches = |name, expected| {
        observed(name).is_some_and(|file| file.matches_after_publication(expected))
    };
    let displaced = observed(&temp.name).ok_or_else(recovery)?;
    if !matches(name, staged) {
        return Err(recovery());
    }
    let changed = !displaced.matches_after_publication(reviewed);
    if changed {
        // Restore a racing writer's version only while both names still point
        // to the files we just inspected. Verify the reverse exchange, too.
        if observed(&temp.name).as_ref() != Some(&displaced)
            || !matches(name, staged)
            || exchange(&directory.file, &temp.name, name).is_err()
            || !confirms_publication(path, directory, &displaced).unwrap_or(false)
            || !matches(&temp.name, staged)
        {
            return Err(recovery());
        }
    } else if !confirms_publication(path, directory, staged).unwrap_or(false)
        || observed(&temp.name).as_ref() != Some(&displaced)
    {
        return Err(recovery());
    }
    cap::remove_file(&directory.file, &temp.name).map_err(|_| recovery())?;
    directory_sync.sync_all().map_err(|_| UNCERTAIN)?;
    if changed {
        return Err(STALE.into());
    }
    Ok(())
}

pub(super) fn publish(
    path: &Path,
    original: Config,
    replacement: &[u8],
    mut validate: impl FnMut() -> Result<()>,
) -> super::Result<()> {
    if !original.snapshot.can_publish() {
        return Err(REFUSED.into());
    }
    let before = locate(path)?;
    let name = filename(path)?;
    let observed = read_file(&before, name)?.map(|(file, _)| file);
    if inspect_directory(&before.file)? != original.snapshot.directory
        || before.missing != original.snapshot.missing
        || observed != original.snapshot.file
    {
        return Err(STALE.into());
    }
    validate()?;
    let directory = complete_directory(before)?;
    let staged_name = PathBuf::from(format!(".datastratum-{}.tmp", new_id()));
    let mut writer = private_temp(&directory.file, &staged_name)?;
    let mut temp = Temporary {
        directory: &directory.file,
        name: staged_name,
        clean_on_drop: true,
    };
    writer
        .write_all(replacement)
        .and_then(|()| writer.sync_all())
        .map_err(|_| IO)?;
    let staged = FileSnapshot {
        stamp: stamp(&writer, &directory.path.join(&temp.name))?,
        digest: Sha256::digest(replacement).into(),
    };
    drop(writer);

    // Resolve the approved path again after flushing the staged replacement.
    // The actual publish and cleanup use directory handles, never absolute paths.
    let current = locate(path).map_err(|_| STALE)?;
    #[cfg(unix)]
    let directory_sync = directory_sync_handle(&current.file)?;
    let current_file = read_file(&current, name)
        .map_err(|_| STALE)?
        .map(|(file, _)| file);
    let staged_file = read_file(&directory, &temp.name)
        .map_err(|_| STALE)?
        .map(|(file, _)| file);
    if !current.missing.is_empty()
        || inspect_directory(&current.file)? != inspect_directory(&directory.file)?
        || current_file != original.snapshot.file
        || staged_file.as_ref() != Some(&staged)
    {
        return Err(STALE.into());
    }

    // Consent must still be fresh after all staging and verification work.
    validate()?;
    if let Some(_reviewed) = current_file.as_ref() {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        return replace_existing(
            path,
            &current,
            &directory_sync,
            &mut temp,
            _reviewed,
            &staged,
        );
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        return Err(REFUSED.into());
    } else {
        // The first install cannot clobber a file that appeared after inspection.
        cap::hard_link(temp.directory, &temp.name, &current.file, name).map_err(|_| STALE)?;
        cap::remove_file(temp.directory, &temp.name).map_err(|_| UNCERTAIN)?;
        temp.clean_on_drop = false;
        #[cfg(unix)]
        directory_sync.sync_all().map_err(|_| UNCERTAIN)?;
    }

    if !confirms_publication(path, &current, &staged).map_err(|_| UNCERTAIN)? {
        return Err(UNCERTAIN.into());
    }
    Ok(())
}
