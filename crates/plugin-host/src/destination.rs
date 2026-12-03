use crate::{MAX_OUTPUT, Result};
use cap_primitives::{
    ambient_authority,
    fs::{self, FollowSymlinks},
};
use same_file::Handle;
use std::{
    fs::File,
    io::ErrorKind,
    path::{Path, PathBuf},
};
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

const FILE: &str = "The selected output folder or file changed or is unavailable.";
pub struct Destination {
    path: PathBuf,
    dir: File,
    id: Handle,
}
impl Destination {
    pub fn capture(path: &Path, extension: &str) -> Result<Self> {
        if !path.is_absolute()
            || !path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        {
            return Err("Choose an unused filename with the formatter's extension.");
        }
        let name = path.file_name().ok_or(FILE)?;
        let parent = path
            .parent()
            .ok_or(FILE)?
            .canonicalize()
            .map_err(|_| FILE)?;
        let dir = fs::open_ambient_dir(&parent, ambient_authority()).map_err(|_| FILE)?;
        if !matches!(fs::stat(&dir,Path::new(name),FollowSymlinks::No),Err(e) if e.kind()==ErrorKind::NotFound)
        {
            return Err("Choose an unused output filename.");
        }
        let id = Handle::from_file(dir.try_clone().map_err(|_| FILE)?).map_err(|_| FILE)?;
        Ok(Self {
            path: parent.join(name),
            dir,
            id,
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    fn verify_parent(&self) -> Result<()> {
        let parent = self.path.parent().ok_or(FILE)?;
        let current = fs::open_ambient_dir(parent, ambient_authority())
            .and_then(Handle::from_file)
            .map_err(|_| FILE)?;
        if current != self.id {
            return Err(FILE);
        }
        Ok(())
    }
    pub fn publish(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_OUTPUT {
            return Err(FILE);
        }
        self.verify_parent()?;
        let dest = Path::new(self.path.file_name().ok_or(FILE)?);
        #[cfg(unix)]
        unix::publish(&self.dir, dest, bytes).map_err(|_| FILE)?;
        #[cfg(windows)]
        windows::publish(&self.dir, dest, bytes).map_err(|_| FILE)?;
        self.verify_parent()
    }
}
