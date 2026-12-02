//! All output operations are relative to the originally selected directory handle.
use super::*;
use cap_primitives::fs as cap;
use datastratum_workspace::Folder;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{ErrorKind, Read, Write},
};
const OUTPUT: &str = "The selected private output directory is unavailable or has changed.";
const LIMIT: u64 = 1024 * 1024 * 1024;
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Destination {
    pub path: PathBuf,
    identity: String,
}
pub(super) struct Bound {
    folder: Folder,
    dir: File,
}
fn options() -> cap::OpenOptions {
    let mut o = cap::OpenOptions::new();
    o._cap_fs_ext_follow(cap::FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap::OpenOptionsExt;
        o.mode(0o600)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    o
}
fn filename(run: &str) -> Result<PathBuf> {
    let run = Uuid::parse_str(run).map_err(|_| OUTPUT)?;
    Ok(format!("datastratum-{run}.dump").into())
}
fn partial(run: &str) -> Result<PathBuf> {
    Ok(format!(".{}.partial", filename(run)?.display()).into())
}
pub(super) fn outside(path: &Path, restricted: &Path) -> Result<bool> {
    let restricted = Folder::open(restricted).map_err(|_| OUTPUT)?;
    for ancestor in path.ancestors() {
        let dir = Folder::open(ancestor).map_err(|_| OUTPUT)?;
        if dir.same_directory(&restricted) {
            return Ok(false);
        }
    }
    Ok(true)
}
impl Destination {
    pub fn select(path: &Path, workspace: &Path) -> Result<Self> {
        let f = Folder::open(path).map_err(|_| OUTPUT)?;
        if !outside(f.path(), workspace)? {
            return Err("Choose a private output folder outside the portable workspace.".into());
        }
        let dest = Self {
            path: f.path().to_owned(),
            identity: f.identity().into(),
        };
        let bound = dest.open()?;
        let name = partial(&id())?;
        let test = cap::open(&bound.dir, &name, options().write(true).create_new(true))
            .map_err(|_| "The output directory is not writable.")?;
        drop(test);
        cap::remove_file(&bound.dir, &name).map_err(|_| OUTPUT)?;
        bound.check()?;
        Ok(dest)
    }
    pub fn open(&self) -> Result<Bound> {
        let folder = Folder::open(&self.path).map_err(|_| OUTPUT)?;
        if folder.identity() != self.identity {
            return Err(OUTPUT.into());
        }
        crate::private_state::check_output_dir(folder.path())?;
        let dir = folder.clone_directory_handle().map_err(|_| OUTPUT)?;
        Ok(Bound { folder, dir })
    }
    pub fn archive(&self, run: &str) -> Result<PathBuf> {
        Ok(self.path.join(filename(run)?))
    }
}
fn copy(mut src: File, dst: &mut File, e: &ledger::Evidence, stop: &AtomicBool) -> Result<()> {
    let metadata = src.metadata().map_err(|_| OUTPUT)?;
    if !metadata.is_file() || metadata.len() != e.bytes || e.bytes == 0 || e.bytes > LIMIT {
        return Err("The archive size or type differs from its receipt.".into());
    }
    let mut digest = Sha256::new();
    let mut total = 0;
    let mut buf = [0; 65536];
    loop {
        if stop.load(Ordering::Acquire) {
            return Err("The output check was cancelled.".into());
        }
        let n = src.read(&mut buf).map_err(|_| OUTPUT)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > e.bytes {
            return Err("The archive changed while being read.".into());
        }
        digest.update(&buf[..n]);
        dst.write_all(&buf[..n]).map_err(|_| OUTPUT)?;
    }
    if total != e.bytes || format!("{:x}", digest.finalize()) != e.sha256 {
        return Err("The archive bytes differ from the original receipt.".into());
    }
    Ok(())
}
impl Bound {
    fn check(&self) -> Result<()> {
        crate::private_state::check_output_dir(self.folder.path())?;
        self.folder.is_current().map_err(|_| OUTPUT.into())
    }
    pub fn stage_snapshot(
        self,
        run: &str,
        capture: &datastratum_postgres::snapshot::PortableCapture,
    ) -> Result<Prepared> {
        self.check()?;
        let name = filename(run)?.with_extension("schema.json");
        let temp = PathBuf::from(format!(".{}.partial", name.display()));
        let mut file = cap::open(&self.dir, &temp, options().write(true).create_new(true))
            .map_err(|_| OUTPUT)?;
        let staged = Prepared {
            bound: self,
            temp,
            final_name: name,
        };
        serde_json::to_writer(&mut file, capture).map_err(|_| OUTPUT)?;
        file.sync_all().map_err(|_| OUTPUT)?;
        Ok(staged)
    }
    pub fn stage(
        self,
        spool: &Path,
        run: &str,
        e: &ledger::Evidence,
        stop: &AtomicBool,
    ) -> Result<Prepared> {
        self.check()?;
        let name = partial(run)?;
        let mut tmp = cap::open(&self.dir, &name, options().write(true).create_new(true))
            .map_err(|_| OUTPUT)?;
        let staged = Prepared {
            bound: self,
            temp: name,
            final_name: filename(run)?,
        };
        copy(File::open(spool).map_err(|_| OUTPUT)?, &mut tmp, e, stop)?;
        tmp.sync_all().map_err(|_| OUTPUT)?;
        Ok(staged)
    }
    pub fn read(
        &self,
        run: &str,
        e: Option<&ledger::Evidence>,
        stop: &AtomicBool,
        scratch: &Path,
    ) -> Result<Option<tempfile::NamedTempFile>> {
        self.check()?;
        let name = filename(run)?;
        let source = match cap::open(&self.dir, &name, options().read(true)) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                self.check()?;
                return Ok(None);
            }
            other => other.map_err(|_| OUTPUT)?,
        };
        let evidence = e.ok_or("An output exists without a recorded original archive digest.")?;
        let mut dest = tempfile::NamedTempFile::new_in(scratch).map_err(|_| PRIVATE)?;
        copy(source, dest.as_file_mut(), evidence, stop)?;
        self.check()?;
        Ok(Some(dest))
    }
    pub fn snapshot_present(&self, run: &str, digest: &str) -> Result<bool> {
        use datastratum_postgres::snapshot::{BYTE_LIMIT, PortableCapture};
        self.check()?;
        let file = match cap::open(
            &self.dir,
            &filename(run)?.with_extension("schema.json"),
            options().read(true),
        ) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.check()?;
                return Ok(false);
            }
            other => other.map_err(|_| OUTPUT)?,
        };
        let meta = file.metadata().map_err(|_| OUTPUT)?;
        let limit = (BYTE_LIMIT + 4096) as u64;
        if !meta.is_file() || meta.len() > limit {
            return Err("The schema snapshot type or size differs from its receipt.".into());
        }
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| OUTPUT)?;
        if bytes.len() as u64 != meta.len() {
            return Err("The snapshot changed during verification.".into());
        }
        let capture: PortableCapture = serde_json::from_slice(&bytes)
            .map_err(|_| "The local schema snapshot contents changed.")?;
        capture
            .verify()
            .map_err(|_| "The local schema snapshot fingerprint changed.")?;
        if capture.fingerprint != digest {
            return Err("The local schema snapshot differs from the original run.".into());
        }
        self.check()?;
        Ok(true)
    }
    pub fn discard_partial(&self, run: &str) -> Result<()> {
        self.check()?;
        let manifest = filename(run)?.with_extension("schema.json");
        for tmp in [
            partial(run)?,
            format!(".{}.partial", manifest.display()).into(),
        ] {
            match cap::remove_file(&self.dir, &tmp) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(_) => return Err(OUTPUT.into()),
            }
        }
        Ok(())
    }
}
pub struct Prepared {
    bound: Bound,
    temp: PathBuf,
    final_name: PathBuf,
}
impl Prepared {
    pub fn path(&self) -> PathBuf {
        self.bound.folder.path().join(&self.final_name)
    }
    pub fn publish(&self, possibly_published: &mut bool) -> Result<()> {
        self.bound.check()?;
        cap::hard_link(
            &self.bound.dir,
            &self.temp,
            &self.bound.dir,
            &self.final_name,
        )
        .map_err(|e| {
            *possibly_published = !matches!(
                e.kind(),
                ErrorKind::AlreadyExists
                    | ErrorKind::PermissionDenied
                    | ErrorKind::NotFound
                    | ErrorKind::Unsupported
            );
            "The file could not be published. An existing output was preserved."
        })?;
        *possibly_published = true;
        #[cfg(unix)]
        self.bound
            .dir
            .sync_all()
            .map_err(|_| "The archive directory could not confirm durable publication.")?;
        self.bound.check()
    }
}
impl Drop for Prepared {
    fn drop(&mut self) {
        let _ = cap::remove_file(&self.bound.dir, &self.temp);
    }
}
