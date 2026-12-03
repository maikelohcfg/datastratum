//! Bounded, non-executing reader for versioned, Git-shareable workspaces.
mod disk;
pub mod job;
mod manifest;
#[cfg(test)]
mod tests;
#[cfg(unix)]
pub mod unix_permissions;
#[cfg(windows)]
pub mod windows_acl;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    path::{Path, PathBuf},
};

const MANIFEST: &str = "datastratum.yaml";
pub const MAX_YAML_BYTES: usize = 64 * 1024;
pub const MAX_SQL_BYTES: usize = 512 * 1024;
pub const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CONNECTIONS: usize = 32;
pub const MAX_QUERIES: usize = 64;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error(
        "This workspace requires unsupported format version {0}. This desktop supports version 1."
    )]
    Incompatible(u64),
    #[error("The workspace contains an invalid manifest, connection definition or text file.")]
    Invalid,
    #[error("The workspace contains an unsafe path or file type.")]
    Unsafe,
    #[error("The workspace exceeds the supported file count or byte limits.")]
    Limit,
    #[error(
        "The selected folder or its files changed during inspection. Reopen or refresh the workspace."
    )]
    Changed,
    #[error("The workspace folder or a listed file could not be opened.")]
    Unavailable,
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, PartialEq, Eq)]
pub struct WorkspaceFile {
    pub path: String,
    pub content: String,
}
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectionRef {
    pub path: String,
    pub id: String,
    pub driver: String,
    pub environment: String,
}
#[derive(Clone, PartialEq, Eq)]
pub struct QueryRef {
    pub path: String,
    pub connection: String,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Artifact {
    pub path: String,
    pub kind: &'static str,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub jobs: Vec<job::Job>,
    pub artifacts: Vec<Artifact>,
    pub name: String,
    pub fingerprint: String,
    pub files: Vec<WorkspaceFile>,
    pub connections: Vec<ConnectionRef>,
    pub queries: Vec<QueryRef>,
}

pub struct Folder {
    path: PathBuf,
    handle: File,
    id: disk::Id,
    identity: String,
}

impl Folder {
    pub fn open(path: &Path) -> Result<Self> {
        let path = disk::root_path(path)?;
        let handle = disk::open_root(&path)?;
        let id = disk::directory_id(&handle)?;
        let mut hash = Sha256::new();
        hash.update(b"DataStratum portable workspace folder v1\0");
        hash.update(id.volume.to_be_bytes());
        hash.update(id.index.to_be_bytes());
        // The native path distinguishes distinct device-local names for the folder.
        hash.update((path.as_os_str().as_encoded_bytes().len() as u64).to_be_bytes());
        hash.update(path.as_os_str().as_encoded_bytes());
        if let Some(birth) = id.birth {
            hash.update(birth.to_be_bytes())
        }
        Ok(Self {
            path,
            handle,
            id,
            identity: format!("{:x}", hash.finalize()),
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn same_directory(&self, other: &Self) -> bool {
        self.id == other.id
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }
    pub fn inspect(&self) -> Result<Snapshot> {
        self.inspect_with(|| {})
    }
    pub fn clone_directory_handle(&self) -> Result<File> {
        self.current()?;
        self.handle.try_clone().map_err(|_| Error::Unavailable)
    }
    pub fn is_current(&self) -> Result<()> {
        self.current()
    }
    fn current(&self) -> Result<()> {
        let current = disk::open_root(&self.path)
            .and_then(|f| disk::directory_id(&f))
            .map_err(|_| Error::Changed)?;
        if current == self.id {
            Ok(())
        } else {
            Err(Error::Changed)
        }
    }
    fn inspect_with(&self, during: impl FnOnce()) -> Result<Snapshot> {
        self.current()?;
        let mut read = Inspection {
            folder: self,
            files: Vec::new(),
            stamps: Vec::new(),
            bytes: 0,
        };
        let manifest = manifest::manifest(read.file(MANIFEST, MAX_YAML_BYTES)?)?;
        let mut connections = Vec::new();
        for path in &manifest.connections {
            let connection = manifest::connection(path, read.file(path, MAX_YAML_BYTES)?)?;
            if connections
                .iter()
                .any(|c: &ConnectionRef| c.id == connection.id)
            {
                return Err(Error::Invalid);
            }
            connections.push(connection);
        }
        let mut queries = Vec::new();
        for query in manifest.queries {
            if !connections.iter().any(|c| c.id == query.connection) {
                return Err(Error::Invalid);
            }
            read.file(&query.path, MAX_SQL_BYTES)?;
            queries.push(query);
        }
        let mut jobs: Vec<job::Job> = Vec::new();
        for path in &manifest.jobs {
            let job = job::read(path, read.file(path, MAX_YAML_BYTES)?)?;
            if jobs.iter().any(|old| old.id == job.id)
                || !connections.iter().any(|r| r.id == job.reference)
            {
                return Err(Error::Invalid);
            }
            jobs.push(job);
        }
        for artifact in &manifest.artifacts {
            read.file(&artifact.path, MAX_SQL_BYTES)?;
        }
        // Reopen each name from the pinned folder. A file or intermediate directory
        // replaced during the snapshot must never lend its old stamp to new bytes.
        during();
        for (reviewed, stamp) in read.files.iter().zip(&read.stamps) {
            use std::io::Read;
            let mut current = disk::regular_file(&self.handle, &reviewed.path, self.id.volume)
                .map_err(|_| Error::Changed)?;
            if &disk::stamp(&current)? != stamp {
                return Err(Error::Changed);
            }
            let mut bytes = Vec::with_capacity(reviewed.content.len());
            (&mut current)
                .take(reviewed.content.len() as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| Error::Changed)?;
            if bytes != reviewed.content.as_bytes() || &disk::stamp(&current)? != stamp {
                return Err(Error::Changed);
            }
        }
        self.current()?;
        let fingerprint = fingerprint(&read.files);
        Ok(Snapshot {
            jobs,
            artifacts: manifest.artifacts,
            name: manifest.name,
            fingerprint,
            files: read.files,
            connections,
            queries,
        })
    }
}

struct Inspection<'a> {
    folder: &'a Folder,
    files: Vec<WorkspaceFile>,
    stamps: Vec<disk::Stamp>,
    bytes: usize,
}
impl Inspection<'_> {
    fn file(&mut self, path: &str, limit: usize) -> Result<&str> {
        use std::io::Read;
        let mut file = disk::regular_file(&self.folder.handle, path, self.folder.id.volume)?;
        let before = disk::stamp(&file)?;
        if self.stamps.iter().any(|seen| seen.id == before.id) {
            return Err(Error::Unsafe);
        }
        let budget = limit.min(MAX_TOTAL_BYTES - self.bytes);
        if before.length > budget as u64 {
            return Err(Error::Limit);
        }
        let mut contents = Vec::with_capacity(before.length as usize);
        (&mut file)
            .take(budget as u64 + 1)
            .read_to_end(&mut contents)
            .map_err(|_| Error::Unavailable)?;
        if contents.len() > budget {
            return Err(Error::Limit);
        }
        if before != disk::stamp(&file)? || contents.len() as u64 != before.length {
            return Err(Error::Changed);
        }
        if contents.contains(&0) {
            return Err(Error::Invalid);
        }
        let content = String::from_utf8(contents).map_err(|_| Error::Invalid)?;
        self.bytes += content.len();
        self.stamps.push(before);
        self.files.push(WorkspaceFile {
            path: path.to_owned(),
            content,
        });
        Ok(&self.files.last().expect("just inserted").content)
    }
}
fn fingerprint(files: &[WorkspaceFile]) -> String {
    let mut ordered: Vec<_> = files.iter().collect();
    // The version-one convention sorts by UTF-16 code units, matching JS String.sort.
    ordered.sort_by(|a, b| a.path.encode_utf16().cmp(b.path.encode_utf16()));
    let mut hash = Sha256::new();
    for file in ordered {
        hash.update(file.path.as_bytes());
        hash.update([0]);
        hash.update(format!("{:x}\n", Sha256::digest(file.content.as_bytes())).as_bytes());
    }
    format!("{:x}", hash.finalize())
}
