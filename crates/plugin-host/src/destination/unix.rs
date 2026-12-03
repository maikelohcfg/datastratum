use cap_primitives::fs::{self, DirBuilderExt, DirOptions, FollowSymlinks, OpenOptionsExt};
use datastratum_workspace::unix_permissions::check_private;
use std::{
    fs::File,
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

struct Stage<'a> {
    parent: &'a File,
    name: PathBuf,
    dir: File,
}

fn same_entry(parent: &File, name: &Path, held: &File) -> io::Result<bool> {
    let named = fs::stat(parent, name, FollowSymlinks::No)?;
    let held = held.metadata()?;
    Ok(fs::MetadataExt::dev(&named) == held.dev() && fs::MetadataExt::ino(&named) == held.ino())
}

impl<'a> Stage<'a> {
    fn new(parent: &'a File) -> io::Result<Self> {
        let name = PathBuf::from(format!(".datastratum-plugin-{}", Uuid::new_v4()));
        fs::create_dir(parent, &name, DirOptions::new().mode(0o700))?;
        let dir = fs::open_dir_nofollow(parent, &name)?;
        let stage = Self { parent, name, dir };
        check_private(&stage.dir)?;
        Ok(stage)
    }

    fn publish(&self, target: &File, dest: &Path, bytes: &[u8]) -> io::Result<()> {
        let name = PathBuf::from(Uuid::new_v4().to_string());
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        let mut file = fs::open(&self.dir, &name, &options)?;
        let result = (|| {
            check_private(&file)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            // The source name belongs to the held owner-only directory. Moving
            // that directory cannot redirect this link. The target must be unused.
            fs::hard_link(&self.dir, &name, target, dest)?;
            if !same_entry(target, dest, &file)? {
                return Err(io::Error::other("published file identity changed"));
            }
            Ok(())
        })();
        let _ = fs::remove_file(&self.dir, &name);
        result
    }
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        if same_entry(self.parent, &self.name, &self.dir).unwrap_or(false) {
            let _ = fs::remove_dir(self.parent, &self.name);
        }
    }
}

pub(super) fn publish(target: &File, dest: &Path, bytes: &[u8]) -> io::Result<()> {
    match Stage::new(target) {
        Ok(stage) => stage.publish(target, dest, bytes),
        #[cfg(target_os = "macos")]
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            // A shared destination can impose an inheritable ACL. The private
            // temporary directory also works when it is on the selected volume.
            let temp =
                fs::open_ambient_dir(&std::env::temp_dir(), cap_primitives::ambient_authority())?;
            if temp.metadata()?.dev() != target.metadata()?.dev() {
                return Err(e);
            }
            Stage::new(&temp)?.publish(target, dest, bytes)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn shared_folder_rename_preserves_staging_identity_and_no_clobber() {
        let private = tempfile::tempdir().unwrap();
        let public = private.path().join("shared");
        std::fs::create_dir(&public).unwrap();
        std::fs::set_permissions(&public, std::fs::Permissions::from_mode(0o777)).unwrap();
        let target = fs::open_ambient_dir(&public, cap_primitives::ambient_authority()).unwrap();
        let stage = Stage::new(&target).unwrap();
        let original = public.join(&stage.name);
        let moved = public.join("renamed");
        std::fs::rename(&original, &moved).unwrap();
        std::fs::create_dir(&original).unwrap();
        let dest = Path::new("report.txt");
        stage.publish(&target, dest, b"reviewed output").unwrap();
        assert_eq!(
            stage
                .publish(&target, dest, b"next output")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        drop(stage);
        assert_eq!(
            std::fs::read(public.join(dest)).unwrap(),
            b"reviewed output"
        );
        assert!(original.is_dir());
        assert_eq!(std::fs::read_dir(moved).unwrap().count(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn deny_only_acl_allows_staging_on_selected_volume() {
        let folder = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("/bin/chmod")
            .args(["+a", "everyone deny chown,file_inherit,directory_inherit"])
            .arg(folder.path())
            .status()
            .unwrap();
        assert!(status.success());
        let target =
            fs::open_ambient_dir(folder.path(), cap_primitives::ambient_authority()).unwrap();
        let stage = Stage::new(&target).unwrap();
        stage
            .publish(&target, Path::new("report.txt"), b"reviewed output")
            .unwrap();
        assert_eq!(
            std::fs::read(folder.path().join("report.txt")).unwrap(),
            b"reviewed output"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn shared_folder_with_inheritable_acl_publishes_from_private_staging() {
        let folder = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("/bin/chmod")
            .args([
                "+a",
                "everyone allow read,readattr,file_inherit,directory_inherit",
            ])
            .arg(folder.path())
            .status()
            .unwrap();
        assert!(status.success());
        let target =
            fs::open_ambient_dir(folder.path(), cap_primitives::ambient_authority()).unwrap();
        let name = Path::new("report.txt");
        assert!(Stage::new(&target).is_err());
        publish(&target, name, b"reviewed output").unwrap();
        let file = File::open(folder.path().join(name)).unwrap();
        check_private(&file).unwrap();
        assert_eq!(
            std::fs::read(folder.path().join(name)).unwrap(),
            b"reviewed output"
        );
    }
}
