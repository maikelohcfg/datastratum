use crate::{MAX_OUTPUT, Result};
use cap_primitives::{
    ambient_authority,
    fs::{self, FollowSymlinks, OpenOptions},
};
use same_file::Handle;
use std::{
    fs::File,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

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
    pub fn publish(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_OUTPUT {
            return Err(FILE);
        }
        let parent = self.path.parent().ok_or(FILE)?;
        let current = fs::open_ambient_dir(parent, ambient_authority())
            .and_then(Handle::from_file)
            .map_err(|_| FILE)?;
        if current != self.id {
            return Err(FILE);
        }
        let temp = PathBuf::from(format!(".datastratum-plugin-{}.partial", Uuid::new_v4()));
        #[cfg(unix)]
        let mut f = {
            use cap_primitives::fs::OpenOptionsExt;
            let mut options = OpenOptions::new();
            options.write(true).create_new(true).mode(0o600);
            fs::open(&self.dir, &temp, &options)
        }
        .map_err(|_| FILE)?;
        #[cfg(windows)]
        let mut f =
            datastratum_workspace::windows_acl::create_private_file_at(&self.dir, &temp, false)
                .map_err(|_| FILE)?;
        let result = (|| {
            f.write_all(bytes)
                .and_then(|()| f.sync_all())
                .map_err(|_| FILE)?;
            let staged = Handle::from_file(f.try_clone().map_err(|_| FILE)?).map_err(|_| FILE)?;
            let mut read = OpenOptions::new();
            read.read(true);
            let named = Handle::from_file(fs::open(&self.dir, &temp, &read).map_err(|_| FILE)?)
                .map_err(|_| FILE)?;
            if named != staged {
                return Err(FILE);
            }
            let dest = Path::new(self.path.file_name().ok_or(FILE)?);
            // link(2)/CreateHardLink fails atomically if the destination exists, even
            // if another application creates it after the user's native Save As.
            fs::hard_link(&self.dir, &temp, &self.dir, dest).map_err(|_| FILE)
        })();
        let _ = fs::remove_file(&self.dir, &temp);
        result
    }
}
