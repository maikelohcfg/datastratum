use crate::fields::canonical_host;
use crate::{Error, ProfileStore};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

/// OpenSSH SHA256 fingerprint of a complete two-field Ed25519 public key.
pub fn fingerprint(presented: &str) -> Result<String, Error> {
    let payload = presented
        .strip_prefix("ssh-ed25519 ")
        .ok_or(Error::InvalidKey)?;
    // RFC 8709 wraps the algorithm and 32-byte public key in two SSH strings.
    let encoded_prefix = b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20";
    if payload.len() != 68 {
        return Err(Error::InvalidKey);
    }
    let blob = STANDARD.decode(payload).map_err(|_| Error::InvalidKey)?;
    if blob.len() != 51 || !blob.starts_with(encoded_prefix) {
        return Err(Error::InvalidKey);
    }
    Ok(format!(
        "SHA256:{}",
        STANDARD_NO_PAD.encode(Sha256::digest(&blob))
    ))
}

fn endpoint(host: &str, port: u16) -> Result<String, Error> {
    if port == 0 {
        return Err(Error::InvalidField("bastion port"));
    }
    canonical_host(host).ok_or(Error::InvalidField("bastion host"))
}

impl ProfileStore {
    pub fn pinned_key(&self, host: &str, port: u16) -> Result<Option<String>, Error> {
        let host = endpoint(host, port)?;
        let key: Option<String> = self
            .db
            .query_row(
                "SELECT public_key FROM bastion_key WHERE host=?1 AND port=?2",
                params![host, port],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(key) = &key {
            fingerprint(key).map_err(|_| Error::Corrupt)?;
        }
        Ok(key)
    }

    /// The transport supplies the presented public key. The administrator's
    /// fingerprint comes from a separate trusted channel. A changed pin stays
    /// blocked even if the caller supplies the new key's correct fingerprint.
    pub fn compare_install_key(
        &mut self,
        host: &str,
        port: u16,
        presented: &str,
        expected_fingerprint: &str,
    ) -> Result<(), Error> {
        let host = endpoint(host, port)?;
        let actual = fingerprint(presented)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous: Option<String> = tx
            .query_row(
                "SELECT public_key FROM bastion_key WHERE host=?1 AND port=?2",
                params![host, port],
                |row| row.get(0),
            )
            .optional()?;
        if previous.as_deref().is_some_and(|key| key != presented) {
            return Err(Error::KeyMismatch);
        }
        if actual != expected_fingerprint {
            return Err(Error::FingerprintMismatch);
        }
        if previous.is_none() {
            tx.execute(
                "INSERT INTO bastion_key(host,port,public_key) VALUES(?1,?2,?3)",
                params![host, port, presented],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
