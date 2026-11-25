//! Rust-only access to DataStratum's OS vault and explicit session-only storage.

mod access;
mod native;

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::Mutex;

use thiserror::Error;
use uuid::{Uuid, Variant};
use zeroize::Zeroizing;

/// Secret bytes have redacted diagnostics and are erased when the buffer drops.
///
/// ```compile_fail
/// use datastratum_credentials::SecretValue;
/// let secret = SecretValue::new(vec![1, 2, 3]);
/// serde_json::to_string(&secret).unwrap();
/// ```
pub struct SecretValue(Zeroizing<Vec<u8>>);

impl SecretValue {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Borrow the bytes for a specific native operation, such as authenticating a driver.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretValue([REDACTED])")
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum CredentialStorage {
    Native,
    SessionOnly,
}

/// An opaque reference suitable for non-secret connection metadata.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct CredentialRef {
    storage: CredentialStorage,
    id: Uuid,
}

impl CredentialRef {
    pub fn storage(self) -> CredentialStorage {
        self.storage
    }
}

impl fmt::Display for CredentialRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scope = match self.storage {
            CredentialStorage::Native => "native",
            CredentialStorage::SessionOnly => "session",
        };
        write!(formatter, "{scope}:{}", self.id)
    }
}

impl FromStr for CredentialRef {
    type Err = VaultError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (scope, raw_id) = text.split_once(':').ok_or(VaultError::InvalidReference)?;
        let storage = match scope {
            "native" => CredentialStorage::Native,
            "session" => CredentialStorage::SessionOnly,
            _ => return Err(VaultError::InvalidReference),
        };
        let id = Uuid::try_parse(raw_id).map_err(|_| VaultError::InvalidReference)?;
        if id.get_version_num() != 4
            || id.get_variant() != Variant::RFC4122
            || id.to_string() != raw_id
        {
            return Err(VaultError::InvalidReference);
        }
        Ok(Self { storage, id })
    }
}

#[derive(Debug, Eq, PartialEq, Error)]
pub enum VaultError {
    #[error("invalid credential reference")]
    InvalidReference,
    #[error("credential reference belongs to a different storage mode")]
    WrongStorage,
    #[error("credential does not exist")]
    Missing,
    #[error("credential reference is already in use or ambiguous")]
    Conflict,
    #[error("credential storage is unavailable or locked")]
    Unavailable,
    #[error("the native vault rejected this value")]
    Rejected,
    #[error("the native vault could not read the credential")]
    ReadFailure,
    #[error("the native vault could not confirm the change to {0}")]
    UnconfirmedChange(CredentialRef),
}

/// Native calls can block on the OS. Run them on a bounded native worker.
pub struct CredentialVault {
    backend: Backend,
}

enum Backend {
    Native(native::NativeVault),
    SessionOnly(Mutex<HashMap<Uuid, SecretValue>>),
}

impl CredentialVault {
    pub fn native() -> Result<Self, VaultError> {
        Ok(Self {
            backend: Backend::Native(native::NativeVault::open()?),
        })
    }

    /// Check the current user's configured native destination. This reads platform
    /// status only. A lock, timeout or unverified capability disables native entry.
    pub fn native_accessible(&self) -> bool {
        matches!(self.backend, Backend::Native(_)) && access::accessible()
    }

    /// Open the provider and check native entry access under one deadline.
    /// This also bounds initial Linux Secret Service session negotiation.
    pub fn open_accessible_native() -> Option<Self> {
        access::open_native()
    }

    /// Select this mode explicitly, including after native storage is unavailable.
    pub fn session_only() -> Self {
        Self {
            backend: Backend::SessionOnly(Mutex::new(HashMap::new())),
        }
    }

    pub fn storage(&self) -> CredentialStorage {
        match &self.backend {
            Backend::Native(_) => CredentialStorage::Native,
            Backend::SessionOnly(_) => CredentialStorage::SessionOnly,
        }
    }

    pub fn create(&self, secret: &SecretValue) -> Result<CredentialRef, VaultError> {
        let reference = CredentialRef {
            storage: self.storage(),
            id: Uuid::new_v4(),
        };
        self.create_at(reference, secret)?;
        Ok(reference)
    }

    /// Create a new item at an ID reserved by the native profile journal.
    /// Recording that ID before the store call allows abandoned items to be reconciled.
    pub fn create_at(
        &self,
        reference: CredentialRef,
        secret: &SecretValue,
    ) -> Result<(), VaultError> {
        self.check_scope(reference)?;
        match &self.backend {
            Backend::Native(native) => native.create(reference, secret)?,
            Backend::SessionOnly(secrets) => {
                let mut secrets = secrets.lock().map_err(|_| VaultError::Unavailable)?;
                let std::collections::hash_map::Entry::Vacant(slot) = secrets.entry(reference.id)
                else {
                    return Err(VaultError::Conflict);
                };
                slot.insert(SecretValue::new(secret.expose().to_vec()));
            }
        }
        Ok(())
    }

    pub fn resolve(&self, reference: CredentialRef) -> Result<SecretValue, VaultError> {
        self.check_scope(reference)?;
        match &self.backend {
            Backend::Native(native) => native.resolve(reference),
            Backend::SessionOnly(secrets) => {
                let secrets = secrets.lock().map_err(|_| VaultError::Unavailable)?;
                let secret = secrets.get(&reference.id).ok_or(VaultError::Missing)?;
                Ok(SecretValue::new(secret.expose().to_vec()))
            }
        }
    }

    /// Replace an existing credential while preserving its reference.
    pub fn update(&self, reference: CredentialRef, secret: &SecretValue) -> Result<(), VaultError> {
        self.check_scope(reference)?;
        match &self.backend {
            Backend::Native(native) => native.update(reference, secret),
            Backend::SessionOnly(secrets) => {
                let mut secrets = secrets.lock().map_err(|_| VaultError::Unavailable)?;
                let current = secrets.get_mut(&reference.id).ok_or(VaultError::Missing)?;
                *current = SecretValue::new(secret.expose().to_vec());
                Ok(())
            }
        }
    }

    /// Returns true if an entry was removed, and false if it was already absent.
    pub fn remove(&self, reference: CredentialRef) -> Result<bool, VaultError> {
        self.check_scope(reference)?;
        match &self.backend {
            Backend::Native(native) => native.remove(reference),
            Backend::SessionOnly(secrets) => {
                let mut secrets = secrets.lock().map_err(|_| VaultError::Unavailable)?;
                Ok(secrets.remove(&reference.id).is_some())
            }
        }
    }

    fn check_scope(&self, reference: CredentialRef) -> Result<(), VaultError> {
        if reference.storage != self.storage() {
            return Err(VaultError::WrongStorage);
        }
        Ok(())
    }
}
