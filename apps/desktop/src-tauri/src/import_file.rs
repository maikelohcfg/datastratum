//! Bind a native picker result to the selected file and the reviewed bytes.
use datastratum_duckdb::{Kind, ReadOnlyFile};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const MAX_SOURCE_BYTES: usize = 32 * 1024 * 1024;

pub(crate) struct FileGrant {
    file: ReadOnlyFile,
    path: PathBuf,
    name: String,
    digest: [u8; 32],
    fingerprint: String,
}

fn read_file(file: &ReadOnlyFile) -> Result<Vec<u8>, String> {
    file.read_bounded(MAX_SOURCE_BYTES)
        .map_err(|e| match e.kind {
            Kind::Limit => "The import source exceeds 32 MiB.".to_owned(),
            Kind::Unavailable => "The selected import file could not be read.".to_owned(),
            _ => e.to_string(),
        })
}

impl FileGrant {
    pub fn capture(path: &Path, private_state: &Path) -> Result<Self, String> {
        let file = ReadOnlyFile::capture(path, private_state).map_err(|e| e.to_string())?;
        let name = path
            .file_name()
            .and_then(|x| x.to_str())
            .ok_or("The selected import source has no file name.")?
            .to_owned();
        let digest: [u8; 32] = Sha256::digest(read_file(&file)?).into();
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
    pub fn read(&self) -> Result<Vec<u8>, String> {
        let bytes = read_file(&self.file)?;
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != self.digest {
            return Err("The source file changed. Choose it again and review its contents.".into());
        }
        Ok(bytes)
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
        let second = FileGrant::capture(&path, &state).unwrap();
        assert_eq!(grant.fingerprint(), second.fingerprint());
        let other = root.path().join("other.csv");
        fs::copy(&path, &other).unwrap();
        assert_ne!(
            grant.fingerprint(),
            FileGrant::capture(&other, &state).unwrap().fingerprint()
        );
        fs::write(&path, b"id,name\n1,Anika\n").unwrap();
        assert!(grant.read().is_err());
    }
}
