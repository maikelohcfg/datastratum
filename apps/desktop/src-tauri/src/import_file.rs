//! Bind a native picker result to the selected file and the reviewed bytes.
use datastratum_duckdb::{Kind, ReadOnlyFile};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The most a Parquet source may hold; it is decoded whole. CSV and JSON
/// sources are read as streams and have no size limit.
const MAX_PARQUET_BYTES: usize = 32 * 1024 * 1024;
const CHANGED: &str = "The source file changed. Choose it again and review its contents.";
/// A read the person stopped from the import view.
pub(crate) const STOPPED: &str = "Reading the file was stopped.";

pub(crate) struct FileGrant {
    file: ReadOnlyFile,
    path: PathBuf,
    name: String,
    digest: [u8; 32],
    fingerprint: String,
}

fn unreadable(e: datastratum_duckdb::Error) -> String {
    match e.kind {
        Kind::Limit => "The Parquet source exceeds 32 MiB.".to_owned(),
        Kind::Unavailable => "The selected import file could not be read.".to_owned(),
        _ => e.to_string(),
    }
}

/// Hashes every byte read through it and notes when the end was reached.
struct Hashing<R> {
    inner: R,
    hash: Sha256,
    ended: bool,
}
impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hash.update(&buf[..n]);
        self.ended |= n == 0 && !buf.is_empty();
        Ok(n)
    }
}

/// Hash the whole file, checking `stopped` before each block. A read blocked in
/// the file system ends only when it returns.
fn digest_of(file: &ReadOnlyFile, stopped: &dyn Fn() -> bool) -> Result<[u8; 32], String> {
    let mut contents = file.contents().map_err(unreadable)?;
    let mut hash = Sha256::new();
    let mut block = vec![0; 1 << 16];
    loop {
        if stopped() {
            return Err(STOPPED.into());
        }
        match contents.read(&mut block) {
            Ok(0) => return Ok(hash.finalize().into()),
            Ok(n) => hash.update(&block[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err("The selected import file could not be read.".into()),
        }
    }
}

impl FileGrant {
    #[cfg(test)]
    pub fn capture(path: &Path, private_state: &Path) -> Result<Self, String> {
        Self::capture_until(path, private_state, &|| false)
    }
    /// Capture the file and hash all of it, unless `stopped` turns true first.
    pub fn capture_until(
        path: &Path,
        private_state: &Path,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        let file = ReadOnlyFile::capture(path, private_state).map_err(|e| e.to_string())?;
        let name = path
            .file_name()
            .and_then(|x| x.to_str())
            .ok_or("The selected import source has no file name.")?
            .to_owned();
        let digest = digest_of(&file, stopped)?;
        let (volume, id) = file.identity();
        let fingerprint = format!(
            "{:x}",
            Sha256::new()
                .chain_update(volume.to_le_bytes())
                .chain_update(id.to_le_bytes())
                .chain_update(digest)
                .finalize()
        );
        Ok(Self {
            file,
            path: path.into(),
            name,
            digest,
            fingerprint,
        })
    }
    /// The whole file, for a Parquet source within its size limit.
    pub fn read(&self) -> Result<Vec<u8>, String> {
        let bytes = self
            .file
            .read_bounded(MAX_PARQUET_BYTES)
            .map_err(unreadable)?;
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != self.digest {
            return Err(CHANGED.into());
        }
        Ok(bytes)
    }
    /// Confirm the file's identity, size and modification time without reading it.
    pub fn unchanged(&self) -> Result<(), String> {
        self.file
            .contents()
            .map(drop)
            .map_err(|_| CHANGED.to_owned())
    }
    /// Pass the file to `read` as a stream. The flag is true only when `read`
    /// reached the end and the bytes it read hash to the reviewed digest; a
    /// read that reached the end of other bytes is an error. A read that stopped
    /// early proves nothing about the file, and its value says why it stopped.
    pub fn stream<T>(&self, read: impl FnOnce(&mut dyn Read) -> T) -> Result<(T, bool), String> {
        let mut reader = Hashing {
            inner: self.file.contents().map_err(unreadable)?,
            hash: Sha256::new(),
            ended: false,
        };
        let value = read(&mut reader);
        if !reader.ended {
            return Ok((value, false));
        }
        if <[u8; 32]>::from(reader.hash.finalize()) == self.digest {
            Ok((value, true))
        } else {
            Err(CHANGED.into())
        }
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn fresh_selection_recovers_only_the_same_file_and_bytes() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("private");
        let path = root.path().join("source.csv");
        fs::write(&path, b"id,name\n1,Andre\n").unwrap();
        let grant = FileGrant::capture(&path, &state).unwrap();
        assert_eq!(grant.read().unwrap(), b"id,name\n1,Andre\n");
        let mut text = String::new();
        let (_, whole) = grant
            .stream(|r| r.read_to_string(&mut text).unwrap())
            .unwrap();
        assert!(whole);
        assert_eq!(text, "id,name\n1,Andre\n");
        let (_, whole) = grant.stream(|r| r.read(&mut [0; 4]).unwrap()).unwrap();
        assert!(!whole);
        assert!(grant.unchanged().is_ok());
        let second = FileGrant::capture(&path, &state).unwrap();
        assert_eq!(grant.fingerprint(), second.fingerprint());
        let other = root.path().join("other.csv");
        fs::copy(&path, &other).unwrap();
        assert_ne!(
            grant.fingerprint(),
            FileGrant::capture(&other, &state).unwrap().fingerprint()
        );
        assert_eq!(
            FileGrant::capture_until(&path, &state, &|| true)
                .err()
                .as_deref(),
            Some(STOPPED)
        );
        // A capture stopped half-way through hashing leaves nothing behind in
        // private state, and a later capture of the same file is whole.
        let large = root.path().join("large.csv");
        fs::write(&large, vec![b'x'; 1 << 20]).unwrap();
        let listing = |dir: &Path| -> Vec<_> {
            fs::read_dir(dir)
                .map(|e| e.map(|e| e.unwrap().file_name()).collect())
                .unwrap_or_default()
        };
        let before = listing(&state);
        let blocks = std::cell::Cell::new(0);
        let half = || {
            blocks.set(blocks.get() + 1);
            blocks.get() > 8
        };
        assert_eq!(
            FileGrant::capture_until(&large, &state, &half)
                .err()
                .as_deref(),
            Some(STOPPED)
        );
        assert_eq!(blocks.get(), 9, "stopped half-way through the 16 blocks");
        assert_eq!(listing(&state), before);
        assert!(FileGrant::capture(&large, &state).is_ok());
        assert_eq!(listing(&state), before);
        fs::write(&path, b"id,name\n1,Anika\n").unwrap();
        assert!(grant.read().is_err());
        assert!(grant.unchanged().is_err());
        assert!(
            grant
                .stream(|r| r.read_to_end(&mut Vec::new()).unwrap())
                .is_err()
        );
    }
}
