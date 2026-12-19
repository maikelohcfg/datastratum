//! Memory, threads and spill space for DuckDB sources opened by this process.
//!
//! Each step of a browse stays bounded by the page limits. These settings decide how
//! much memory a single native statement may use and how much it may spill to disk
//! before DuckDB refuses it, so large sorts and deep reads finish instead of failing.
use crate::{Kind, Result};
use std::{
    path::{Path, PathBuf},
    sync::RwLock,
};

/// The memory one source may use when nothing else is configured: DuckDB's own floor
/// for a useful sort, and the value every source used before resources were configurable.
pub const DEFAULT_MEMORY_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spill {
    /// A private folder for spill files. Each source gets its own subfolder.
    pub root: PathBuf,
    /// The most spill space one source may use. Each open source has its own budget,
    /// further limited to a quarter of the disk space free when it opens.
    pub budget_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resources {
    pub memory_bytes: u64,
    pub threads: u32,
    pub spill: Option<Spill>,
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            memory_bytes: DEFAULT_MEMORY_BYTES,
            threads: 1,
            spill: None,
        }
    }
}

/// Where and how large the analytics workspace may grow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Analytics {
    /// A private folder. Each workspace gets its own subfolder, removed when it closes.
    pub root: PathBuf,
    pub memory_bytes: u64,
    pub threads: u32,
    /// The most disk one workspace may use: its database file, log and spill files.
    pub disk_budget_bytes: u64,
}

static BROWSING: RwLock<Option<Resources>> = RwLock::new(None);
static ANALYTICS: RwLock<Option<Analytics>> = RwLock::new(None);
/// Spill subfolders carry this prefix so leftovers can be recognised after a crash.
pub(crate) const PREFIX: &str = "duckdb-spill-";
/// Analytics workspace folders carry this prefix for the same reason.
const WORKSPACE_PREFIX: &str = "analytics-";

/// Sets the resources for sources opened from now on. Already open sources keep theirs.
pub fn configure_browsing(resources: Resources) {
    *BROWSING.write().unwrap_or_else(|e| e.into_inner()) = Some(resources);
}

/// Places analytics workspaces opened from now on in a file under `root`.
pub fn configure_analytics(analytics: Analytics) {
    *ANALYTICS.write().unwrap_or_else(|e| e.into_inner()) = Some(analytics);
}

pub(crate) fn analytics() -> Option<Analytics> {
    ANALYTICS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

impl Analytics {
    /// Creates a new private folder for one workspace, owned by this process until the
    /// returned folder is dropped.
    pub(crate) fn reserve(&self) -> Result<Folder> {
        Folder::create(&self.root, WORKSPACE_PREFIX)
    }
}

/// A private folder this process owns. Its name carries the process id and a random
/// part, and it did not exist before, so it is never a folder an earlier process left.
/// The process keeps `owner.lock` inside it locked while it uses the folder; at startup,
/// a folder whose lock can be taken has no owner left and is removed. The operating
/// system releases the lock when the process ends, however it ends.
pub(crate) struct Folder {
    dir: PathBuf,
    lock: Option<std::fs::File>,
}

/// The lock file of an owned folder. It appears under this name only once it is locked.
const OWNER: &str = "owner.lock";

impl Folder {
    fn create(root: &Path, prefix: &str) -> Result<Self> {
        Self::create_with(root, prefix, |lock| lock.try_lock())
    }
    /// `lock` takes the owner lock. Where the file system does not support locks, the
    /// folder is kept without `owner.lock`, named by this process's id like the folders
    /// of earlier versions: startup cleanup then removes it only once that process has
    /// ended, on Unix, and keeps it elsewhere.
    pub(crate) fn create_with(
        root: &Path,
        prefix: &str,
        lock: impl Fn(&std::fs::File) -> std::result::Result<(), std::fs::TryLockError>,
    ) -> Result<Self> {
        private_dir(root)?;
        let dir = tempfile::Builder::new()
            .prefix(&format!("{prefix}{}-", std::process::id()))
            .rand_bytes(12)
            .tempdir_in(root)?
            .keep();
        let claimed = private_dir(&dir).and_then(|()| {
            // Lock under a temporary name, then rename: a cleanup that finds `owner.lock`
            // can never take the lock between its creation and its locking.
            let claiming = dir.join("owner.claiming");
            let file = std::fs::File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&claiming)?;
            // A lock daemon that is briefly unreachable can refuse once on a file
            // system that supports locks: try again before going without one.
            let locked = match lock(&file) {
                Err(std::fs::TryLockError::Error(_)) => lock(&file),
                other => other,
            };
            match locked {
                Ok(()) => {
                    std::fs::rename(&claiming, dir.join(OWNER))?;
                    Ok(Some(file))
                }
                // No other process knows this new file, so only a file system without
                // locks refuses it.
                Err(std::fs::TryLockError::Error(_)) => {
                    drop(file);
                    std::fs::remove_file(&claiming)?;
                    Ok(None)
                }
                Err(e) => Err(std::io::Error::from(e).into()),
            }
        });
        match claimed {
            Ok(lock) => Ok(Self { dir, lock }),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }
    pub(crate) fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // Close the lock first: Windows does not remove a folder with an open file.
        drop(self.lock.take());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Bytes of the regular files under `dir`. Links are not followed.
pub fn folder_bytes(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                Some(folder_bytes(&entry.path()))
            } else if kind.is_file() {
                entry.metadata().ok().map(|m| m.len())
            } else {
                None
            }
        })
        .sum()
}

pub(crate) fn browsing() -> Resources {
    BROWSING
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

impl Spill {
    /// Creates a new private subfolder for one database instance, with a spill budget
    /// read against the disk space free now.
    pub(crate) fn reserve(&self) -> Result<(Folder, u64)> {
        let dir = Folder::create(&self.root, PREFIX)?;
        // Leave most of the disk to everything else: at most a quarter of what is free.
        let budget = free_disk_bytes(&self.root)
            .map_or(self.budget_bytes, |free| self.budget_bytes.min(free / 4));
        Ok((dir, budget))
    }
}

fn private_dir(dir: &Path) -> Result<()> {
    match std::fs::create_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if std::fs::symlink_metadata(dir)?.file_type().is_symlink() {
        return Err(Kind::Protected.into());
    }
    Ok(())
}

/// Removes spill and analytics folders left by processes that ended without closing
/// them. Call once at startup, before any source opens. A folder is removed when its
/// owner lock can be taken, which happens only once the process that made it has ended,
/// on every platform. A folder without `owner.lock` was made by an earlier version, or
/// is being made right now: on Unix it is removed when the process named in it no longer
/// runs; elsewhere it is kept. Returns how many folders it removed.
pub fn remove_leftover_spill(root: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some(rest) = name
                .strip_prefix(PREFIX)
                .or_else(|| name.strip_prefix(WORKSPACE_PREFIX))
            else {
                return false;
            };
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                return false;
            }
            let owner = std::fs::File::options()
                .read(true)
                .write(true)
                .open(entry.path().join(OWNER));
            match owner {
                // The lock is released when `lock` closes, before the folder is removed.
                // No process opens an existing folder, so none can claim it in between.
                Ok(lock) => lock.try_lock().is_ok(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => rest
                    .split('-')
                    .next()
                    .and_then(|pid| pid.parse::<u32>().ok())
                    .is_some_and(|pid| !running(pid)),
                Err(_) => false,
            }
        })
        .filter(|entry| std::fs::remove_dir_all(entry.path()).is_ok())
        .count()
}

/// Whether a process with this id is running. Another DataStratum may use its folders.
fn running(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        // Signal 0 checks for existence and permission without delivering anything.
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        let alive = unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        return alive;
    }
    // Elsewhere the process cannot be checked, so every folder is treated as in use:
    // removing one could delete the closed spill files of another running DataStratum.
    #[allow(unreachable_code)]
    true
}

/// Physical memory of this machine, when the platform reports it.
pub fn machine_memory_bytes() -> Option<u64> {
    #[cfg(unix)]
    {
        // sysconf has no preconditions and returns -1 when a value is unknown.
        let pages = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) };
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if pages > 0 && size > 0 {
            return (pages as u64).checked_mul(size as u64);
        }
    }
    None
}

/// Free space on the volume holding `path`, when the platform reports it.
pub fn free_disk_bytes(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let raw = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // statvfs writes only into the zeroed struct it is given.
        if unsafe { libc::statvfs(raw.as_ptr(), &mut stat) } == 0 {
            return (stat.f_bavail as u64).checked_mul(stat.f_frsize as u64);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut available = 0u64;
        // GetDiskFreeSpaceExW reads the NUL-terminated path and writes only the one
        // counter it is given; the others may be null.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            return Some(available);
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = path;
    None
}
