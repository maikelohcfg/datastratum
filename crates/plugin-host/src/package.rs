use crate::{CAPABILITY, Result, VERSION};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, ops::Range, path::Path};

const MAX_EXECUTABLE: usize = 16 * 1024 * 1024;
const MAX_ARCHIVE: usize = MAX_EXECUTABLE + 128 * 1024;
const INVALID: &str = "The package is not a supported regular-file .dsplugin archive.";
const INTEGRITY: &str = "The package digest or signing proof could not be verified.";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub extension: String,
    pub fingerprint: String,
    pub signer: Option<String>,
    pub protocol: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Manifest {
    api_version: u32,
    id: String,
    name: String,
    version: String,
    publisher: String,
    runtime: String,
    entrypoint: String,
    os: String,
    arch: String,
    extension: String,
    capabilities: Vec<String>,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Proof {
    public_key: String,
    signature: String,
}

pub struct Package {
    pub(crate) summary: Summary,
    pub(crate) archive: Vec<u8>,
    binary: Range<usize>,
}
impl Package {
    pub fn read(path: &Path) -> Result<Self> {
        if path.extension().and_then(|s| s.to_str()) != Some("dsplugin") {
            return Err(INVALID);
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let file = options.open(path).map_err(|_| INVALID)?;
        let m = file.metadata().map_err(|_| INVALID)?;
        if !m.is_file() || m.len() > MAX_ARCHIVE as u64 {
            return Err(INVALID);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err(INVALID);
            }
        }
        let mut raw = Vec::with_capacity(m.len() as usize);
        file.take(MAX_ARCHIVE as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|_| INVALID)?;
        Self::parse(raw)
    }
    pub fn parse(archive: Vec<u8>) -> Result<Self> {
        if archive.len() > MAX_ARCHIVE || !archive.len().is_multiple_of(512) {
            return Err(INVALID);
        }
        let mut tar = tar::Archive::new(archive.as_slice());
        let (mut manifest, mut binary, mut proof) = (None, None, None);
        let mut last_end = 0;
        for entry in tar.entries().map_err(|_| INVALID)?.raw(true) {
            let file = entry.map_err(|_| INVALID)?;
            if file.header().entry_type() != tar::EntryType::Regular
                || file.link_name_bytes().is_some()
            {
                return Err(INVALID);
            }
            let (slot, limit) = match file.path_bytes().as_ref() {
                b"manifest.json" => (&mut manifest, 8192),
                b"worker" => (&mut binary, MAX_EXECUTABLE),
                b"signature.json" => (&mut proof, 1024),
                _ => return Err(INVALID),
            };
            if slot.is_some() || file.size() == 0 || file.size() > limit as u64 {
                return Err(INVALID);
            }
            let start = file.raw_file_position() as usize;
            let end = start
                .checked_add(file.size() as usize)
                .filter(|n| *n <= archive.len())
                .ok_or(INVALID)?;
            *slot = Some(start..end);
            last_end = end.next_multiple_of(512);
        }
        // Require the actual USTAR trailer. Hidden concatenated archives never enter a review.
        let tail = archive.get(last_end..).ok_or(INVALID)?;
        if tail.len() < 1024 || tail.iter().any(|b| *b != 0) {
            return Err(INVALID);
        }
        let native = binary.ok_or(INVALID)?;
        let raw_manifest = &archive[manifest.ok_or(INVALID)?];
        let m: Manifest = serde_json::from_slice(raw_manifest).map_err(|_| INVALID)?;
        if m.api_version != VERSION
            || m.os != std::env::consts::OS
            || m.arch != std::env::consts::ARCH
        {
            return Err(
                "The plugin protocol or target platform is incompatible with this desktop.",
            );
        }
        if !valid_id(&m.id)
            || !label(&m.name)
            || !label(&m.publisher)
            || !version(&m.version)
            || m.entrypoint != "worker"
            || m.runtime != "process"
            || m.capabilities != [CAPABILITY]
            || m.extension.is_empty()
            || m.extension.len() > 12
            || !m
                .extension
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        {
            return Err(INVALID);
        }
        if digest(&archive[native.clone()]) != m.sha256 {
            return Err(INTEGRITY);
        }
        let signer = if let Some(range) = proof {
            let proof: Proof = serde_json::from_slice(&archive[range]).map_err(|_| INTEGRITY)?;
            let key = hex::<32>(&proof.public_key)?;
            let sig = hex::<64>(&proof.signature)?;
            UnparsedPublicKey::new(&ED25519, key)
                .verify(raw_manifest, &sig)
                .map_err(|_| INTEGRITY)?;
            Some(digest(&key))
        } else {
            None
        };
        let summary = Summary {
            id: m.id,
            name: m.name,
            publisher: m.publisher,
            version: m.version,
            extension: m.extension,
            fingerprint: digest(&archive),
            signer,
            protocol: VERSION,
        };
        Ok(Self {
            summary,
            archive,
            binary: native,
        })
    }
    pub fn summary(&self) -> &Summary {
        &self.summary
    }
    pub(crate) fn executable(&self) -> &[u8] {
        &self.archive[self.binary.clone()]
    }
}
pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn hex<const N: usize>(s: &str) -> Result<[u8; N]> {
    if s.len() != 2 * N
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(INTEGRITY);
    }
    let mut out = [0; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| INTEGRITY)?;
    }
    Ok(out)
}
fn valid_id(s: &str) -> bool {
    (3..=96).contains(&s.len())
        && s.contains('.')
        && s.split('.').all(|part| {
            !part.is_empty()
                && part.as_bytes()[0].is_ascii_lowercase()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}
fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.trim() == s
        && s.bytes().all(|b| (b' '..=b'~').contains(&b))
}
fn version(s: &str) -> bool {
    s.len() <= 32
        && s.split('.').count() == 3
        && s.split('.').all(|n| {
            n.parse::<u32>().is_ok()
                && n.bytes().all(|b| b.is_ascii_digit())
                && (n == "0" || !n.starts_with('0'))
        })
}
