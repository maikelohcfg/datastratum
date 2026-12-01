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
