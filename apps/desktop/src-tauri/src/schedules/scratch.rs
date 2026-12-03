//! Per-process private archive copies have one owner. Restart cleanup only
//! touches generated work directories after acquiring the schedule journal lock.
use super::*;
use crate::private_state::{check_output_dir, private_dir};
use std::fs;

fn root(state: &Path) -> PathBuf {
    state.join("schedules").join("scratch")
}
pub(super) fn recover(state: &Path) -> Result<()> {
    let root = root(state);
    private_dir(&root).map_err(|_| PRIVATE)?;
    check_output_dir(&root)?;
    for entry in fs::read_dir(root).map_err(|_| PRIVATE)? {
        let entry = entry.map_err(|_| PRIVATE)?;
        if entry.file_type().map_err(|_| PRIVATE)?.is_dir()
            && entry.file_name().to_str().is_some_and(|n| {
                n.strip_prefix("worker-")
                    .is_some_and(|s| Uuid::parse_str(s).is_ok_and(|id| id.to_string() == s))
            })
        {
            // remove_dir_all does not follow symlinks within the scratch directory.
            fs::remove_dir_all(entry.path()).map_err(|_| PRIVATE)?;
        }
    }
    Ok(())
}
pub(super) struct Area(PathBuf);
impl Area {
    pub fn new(state: &Path) -> Result<Self> {
        let dir = root(state);
        check_output_dir(&dir)?;
        let path = dir.join(format!("worker-{}", id()));
        // Only Unix sets a mode on the builder.
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path).map_err(|_| PRIVATE)?;
        let area = Self(path);
        check_output_dir(area.path())?;
        Ok(area)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Area {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.path());
    }
}
