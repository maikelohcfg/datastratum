use crate::Error;
use base64::{Engine, engine::general_purpose::STANDARD};
use datastratum_core::ProfileCaIdentity;
use rustls_pki_types::CertificateDer;
use sha2::{Digest, Sha256};
use std::{fs::OpenOptions, io::Read, path::Path, sync::Arc};

pub const MAX_CA_BYTES: usize = 256 * 1024;
const MAX_CERTIFICATES: usize = 256;

/// Bytes captured in Rust from the user's file selection. Only its identity
/// appears in the portable profile fields or leaves the native host.
#[derive(Clone, Debug)]
pub struct SelectedCa {
    identity: ProfileCaIdentity,
    pem: Arc<[u8]>,
}

pub(super) fn valid_identity(identity: &ProfileCaIdentity) -> bool {
    safe_name(&identity.name)
        && identity.sha256.len() == 64
        && identity
            .sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn safe_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && name.trim() == name
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\\'])
        && !name.chars().any(|c| c.is_control() || matches!(c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}'))
}

impl SelectedCa {
    /// Open the native picker result once. A regular-file check on the actual
    /// descriptor and a bounded read also cover a replacement while opening.
    pub fn read(path: &Path) -> Result<Self, Error> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::InvalidCa)?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = options.open(path).map_err(|_| Error::InvalidCa)?;
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_CA_BYTES as u64)
        {
            return Err(Error::InvalidCa);
        }
        let mut pem = Vec::new();
        file.take(MAX_CA_BYTES as u64 + 1)
            .read_to_end(&mut pem)
            .map_err(|_| Error::InvalidCa)?;
        Self::from_bytes(name, pem)
    }

    pub fn from_bytes(name: &str, pem: Vec<u8>) -> Result<Self, Error> {
        if !safe_name(name) || pem.len() > MAX_CA_BYTES {
            return Err(Error::InvalidCa);
        }
        let text = std::str::from_utf8(&pem).map_err(|_| Error::InvalidCa)?;
        let mut lines = text.lines();
        let mut count = 0;
        while let Some(line) = lines.next() {
            if line.trim_ascii().is_empty() {
                continue;
            }
            if line != "-----BEGIN CERTIFICATE-----" || count == MAX_CERTIFICATES {
                return Err(Error::InvalidCa);
            }
            let mut encoded = String::new();
            loop {
                let body = lines.next().ok_or(Error::InvalidCa)?;
                if body == "-----END CERTIFICATE-----" {
                    break;
                }
                if body.is_empty() || !body.is_ascii() {
                    return Err(Error::InvalidCa);
                }
                encoded.push_str(body);
            }
            let der = STANDARD.decode(encoded).map_err(|_| Error::InvalidCa)?;
            webpki::anchor_from_trusted_cert(&CertificateDer::from(der))
                .map_err(|_| Error::InvalidCa)?;
            count += 1;
        }
        if count == 0 {
            return Err(Error::InvalidCa);
        }
        Ok(Self {
            identity: ProfileCaIdentity {
                name: name.to_owned(),
                sha256: format!("{:x}", Sha256::digest(&pem)),
            },
            pem: pem.into(),
        })
    }

    pub fn identity(&self) -> &ProfileCaIdentity {
        &self.identity
    }
    pub fn bytes(&self) -> &[u8] {
        &self.pem
    }
}
