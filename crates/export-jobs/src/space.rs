//! The free space an export leaves on its destination volume while it writes.
//! An export has no time or size limit, so this reserve is what keeps one that
//! is started and left from filling the volume.
use std::path::Path;
use std::sync::Arc;

/// Space an export leaves free on the destination volume: the reserve a
/// PostgreSQL backup keeps in its archive folder.
pub const RESERVE: u64 = 1024 * 1024 * 1024;
/// Bytes written between two checks of the free space.
pub const SPACE_CHECK: u64 = 64 * 1024 * 1024;

/// Reads the free bytes of the volume holding a folder, or `None` where the
/// platform does not report it.
pub type FreeSpace = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

/// Free bytes for an unprivileged user in the file system holding `dir`.
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0)
        .then(|| (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}
/// Windows reports no figure here, as for PostgreSQL backups, so no check runs.
#[cfg(not(unix))]
pub(crate) fn free_space(_: &Path) -> Option<u64> {
    None
}

fn mebibytes(bytes: u64) -> String {
    format!("{} MiB", bytes / (1024 * 1024))
}

/// Refuse once the volume holding `folder` has less than [`RESERVE`] free.
pub(crate) fn ensure(probe: &FreeSpace, folder: &Path) -> Result<(), String> {
    match probe(folder) {
        Some(free) if free < RESERVE => Err(format!(
            "The export stopped because the destination volume has {} free and an export keeps {} free. No file was published. Free some space, then export again.",
            mebibytes(free),
            mebibytes(RESERVE)
        )),
        _ => Ok(()),
    }
}
