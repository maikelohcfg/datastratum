use std::sync::{Arc, Mutex};

use keyring_core::{CredentialStore, Entry, Error};
use zeroize::Zeroize;

use crate::{CredentialRef, SecretValue, VaultError};

const SERVICE: &str = "org.datastratum.desktop.credentials.v1";

// Keyring providers differ in how they implement upserts. Serializing the desktop's
// native calls also prevents overlapping update/remove operations across vault handles.
static NATIVE_OPERATIONS: Mutex<()> = Mutex::new(());

pub(super) struct NativeVault {
    store: Arc<CredentialStore>,
}

impl NativeVault {
    pub(super) fn open() -> Result<Self, VaultError> {
        Ok(Self {
            store: platform_store()?,
        })
    }

    pub(super) fn create(
        &self,
        reference: CredentialRef,
        secret: &SecretValue,
    ) -> Result<(), VaultError> {
        self.with_entry(reference, |entry| {
            match entry.get_credential() {
                Err(Error::NoEntry) => {}
                Ok(_) => return Err(VaultError::Conflict),
                Err(error) => return Err(redact(error)),
            }
            entry
                .set_secret(secret.expose())
                .map_err(|e| write_error(e, reference))
        })
    }

    pub(super) fn resolve(&self, reference: CredentialRef) -> Result<SecretValue, VaultError> {
        self.with_entry(reference, |entry| {
            entry.get_secret().map(SecretValue::new).map_err(redact)
        })
    }

    pub(super) fn update(
        &self,
        reference: CredentialRef,
        secret: &SecretValue,
    ) -> Result<(), VaultError> {
        self.with_entry(reference, |entry| {
            // Windows wrappers inherit the item's current persistence. Write through our
            // machine-local specifier even if the item was changed in Credential Manager.
            #[cfg(target_os = "windows")]
            let target = {
                entry.get_credential().map_err(redact)?;
                entry
            };
            #[cfg(not(target_os = "windows"))]
            let target = entry.get_credential().map_err(redact)?;
            target
                .set_secret(secret.expose())
                .map_err(|e| write_error(e, reference))
        })
    }

    pub(super) fn remove(&self, reference: CredentialRef) -> Result<bool, VaultError> {
        self.with_entry(reference, |entry| match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(Error::NoEntry) => Ok(false),
            Err(error) => Err(write_error(error, reference)),
        })
    }

    fn with_entry<T>(
        &self,
        reference: CredentialRef,
        operation: impl FnOnce(&Entry) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        let _guard = NATIVE_OPERATIONS
            .lock()
            .map_err(|_| VaultError::Unavailable)?;
        let account = reference.id.to_string();
        #[cfg(target_os = "windows")]
        let entry = Entry::new_in_store_with_modifiers(
            &self.store,
            SERVICE,
            &account,
            &std::collections::HashMap::from([("persistence", "local")]),
        );
        #[cfg(not(target_os = "windows"))]
        let entry = Entry::new_in_store(&self.store, SERVICE, &account);
        operation(&entry.map_err(redact)?)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn platform_store() -> Result<Arc<CredentialStore>, VaultError> {
    #[cfg(target_os = "macos")]
    use apple_native_keyring_store::keychain::Store;
    #[cfg(target_os = "windows")]
    use windows_native_keyring_store::Store;
    #[cfg(target_os = "linux")]
    use zbus_secret_service_keyring_store::Store;

    let store = Store::new().map_err(|_| VaultError::Unavailable)?;
    Ok(store)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn platform_store() -> Result<Arc<CredentialStore>, VaultError> {
    Err(VaultError::Unavailable)
}

// Some keyring errors carry raw secret bytes or free-form platform messages.
// Do not format or chain them into application diagnostics.
fn redact(mut error: Error) -> VaultError {
    match &mut error {
        Error::NoEntry => VaultError::Missing,
        Error::NoStorageAccess(_) | Error::NoDefaultStore => VaultError::Unavailable,
        Error::Invalid(_, _) | Error::TooLong(_, _) => VaultError::Rejected,
        Error::Ambiguous(_) => VaultError::Conflict,
        Error::BadEncoding(bytes) | Error::BadDataFormat(bytes, _) => {
            bytes.zeroize();
            VaultError::ReadFailure
        }
        _ => VaultError::ReadFailure,
    }
}

fn write_error(error: Error, reference: CredentialRef) -> VaultError {
    match redact(error) {
        VaultError::ReadFailure => VaultError::UnconfirmedChange(reference),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CredentialStorage;
    use uuid::Uuid;

    #[test]
    fn native_diagnostics_hide_error_payloads_and_preserve_uncertain_write_references() {
        let marker = "fixture-redaction-marker";
        let invalid = redact(Error::Invalid("secret".into(), marker.into()));
        assert_eq!(invalid, VaultError::Rejected);
        assert!(!format!("{invalid:?} {invalid}").contains(marker));
        let bad_encoding = redact(Error::BadEncoding(marker.as_bytes().to_vec()));
        assert_eq!(bad_encoding, VaultError::ReadFailure);
        assert!(!format!("{bad_encoding:?} {bad_encoding}").contains(marker));

        let reference = CredentialRef {
            storage: CredentialStorage::Native,
            id: Uuid::new_v4(),
        };
        let failure = write_error(
            Error::PlatformFailure(std::io::Error::other(marker).into()),
            reference,
        );
        assert_eq!(failure, VaultError::UnconfirmedChange(reference));
        assert!(!format!("{failure:?} {failure}").contains(marker));
    }
}
