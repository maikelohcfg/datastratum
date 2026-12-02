//! A profile-scoped key is generated in Rust and stored in the operating system vault.
use super::*;
use datastratum_credentials::{
    CredentialRef, CredentialStorage, CredentialVault, SecretValue, VaultError,
};
use sha2::{Digest, Sha256};

const DOMAIN: &[u8] = b"DataStratum/private-fixture/customer-order/v1\0";

pub(super) struct Keys {
    #[cfg(test)]
    test_vault: Option<CredentialVault>,
}
impl Keys {
    pub fn native() -> Self {
        Self {
            #[cfg(test)]
            test_vault: None,
        }
    }
    #[cfg(test)]
    pub fn simulated() -> Self {
        Self {
            test_vault: Some(CredentialVault::session_only()),
        }
    }

    fn with_vault<T>(&self, f: impl FnOnce(&CredentialVault) -> Result<T>) -> Result<T> {
        #[cfg(test)]
        if let Some(vault) = &self.test_vault {
            return f(vault);
        }
        let vault = CredentialVault::open_accessible_native().ok_or(KEY)?;
        f(&vault)
    }
    pub fn available(&self) -> bool {
        self.with_vault(|_| Ok(())).is_ok()
    }
    pub fn create(&self, store: &Store, profile: &str, label: &str) -> Result<FixtureKey> {
        let label = label.trim();
        if label.is_empty() || label.len() > 80 || label.chars().any(char::is_control) {
            return Err(
                "Choose a fixture key label of 1 to 80 UTF-8 bytes without control characters."
                    .into(),
            );
        }
        self.with_vault(|vault| {
            let _lease = store
                .lease("key-creation.lock")?
                .ok_or("Another fixture key is being created. Try again.")?;
            let (key, ready) = store.reserve_key(profile, label)?;
            if ready {
                return Err("A device key already uses this label. Select it or choose a new label to create a different key.".into());
            }
            let reference = reference(vault, &key.id)?;
            // A previous process may have exited after creating the key but before
            // acknowledging the local reservation. Adopt only its exact scoped envelope.
            match vault.resolve(reference) {
                Ok(s) => {
                    key_bytes(&s, profile, &key.id)?;
                }
                Err(VaultError::Missing) => {
                    let mut bytes = prefix(profile, &key.id)?;
                    let start = bytes.len();
                    bytes.resize(start + 32, 0);
                    let result=getrandom::fill(&mut bytes[start..]);
                    let secret = SecretValue::new(bytes);
                    result.map_err(|_| "The operating system could not generate a private fixture key.")?;
                    vault.create_at(reference, &secret).map_err(|_| KEY)?;
                }
                Err(_) => return Err(KEY.into()),
            }
            store.mark_key_ready(&key)?;
            Ok(key)
        })
    }
    pub fn resolve(
        &self,
        store: &Store,
        profile: &str,
        id: &str,
    ) -> Result<(FixtureKey, SecretValue)> {
        let key = store.key(profile, id)?;
        let secret = self.with_vault(|vault| {
            vault
                .resolve(reference(vault, id)?)
                .map_err(|_| KEY.to_owned())
        })?;
        key_bytes(&secret, profile, id)?;
        Ok((key, secret))
    }
}

fn reference(vault: &CredentialVault, id: &str) -> Result<CredentialRef> {
    let namespace = match vault.storage() {
        CredentialStorage::Native => "native",
        CredentialStorage::SessionOnly => "session",
    };
    format!("{namespace}:{}", parse(id)?)
        .parse()
        .map_err(|_| KEY.into())
}
fn prefix(profile: &str, id: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(DOMAIN.len() + 64);
    bytes.extend_from_slice(DOMAIN);
    bytes.extend_from_slice(parse(profile)?.as_bytes());
    bytes.extend_from_slice(parse(id)?.as_bytes());
    Ok(bytes)
}
pub(super) fn key_bytes<'a>(
    secret: &'a SecretValue,
    profile: &str,
    id: &str,
) -> Result<&'a [u8; 32]> {
    let prefix = prefix(profile, id)?;
    secret
        .expose()
        .strip_prefix(prefix.as_slice())
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| KEY.into())
}
pub(super) fn stamp(secret: &SecretValue) -> [u8; 32] {
    Sha256::digest(secret.expose()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_stay_scoped_and_reservations_recover_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let keys = Keys::simulated();
        let profile = Uuid::new_v4().to_string();
        let other = Uuid::new_v4().to_string();
        // Simulate loss of acknowledgement between vault creation and local readiness.
        let (pending, _) = store.reserve_key(&profile, "Fixture A").unwrap();
        let mut value = prefix(&profile, &pending.id).unwrap();
        value.extend_from_slice(&[53; 32]);
        keys.with_vault(|vault| {
            vault
                .create_at(reference(vault, &pending.id)?, &SecretValue::new(value))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        let ready = keys.create(&store, &profile, "Fixture A").unwrap();
        assert_eq!(ready.id, pending.id);
        let secret = keys.resolve(&store, &profile, &ready.id).unwrap().1;
        assert_eq!(key_bytes(&secret, &profile, &ready.id).unwrap(), &[53; 32]);
        assert!(keys.resolve(&store, &other, &ready.id).is_err());
        assert!(keys.create(&store, &profile, "Fixture A").is_err());
        let next = keys.create(&store, &profile, "Fixture B").unwrap();
        let second = keys.resolve(&store, &profile, &next.id).unwrap().1;
        assert_ne!(keys::stamp(&secret), keys::stamp(&second));
        let state = std::fs::read(dir.path().join("private-fixtures/metadata.sqlite")).unwrap();
        assert!(!state.windows(32).any(|w| w == [53; 32]));
        for i in 0..69 {
            let k = keys
                .create(&store, &profile, &format!("Rotation {i}"))
                .unwrap();
            assert_ne!(k.id, ready.id);
        }
        let page = store.keys(&profile, None).unwrap();
        assert_eq!(page.keys.len(), 64);
        let cursor = page.next.unwrap();
        let old = store.keys(&profile, Some(&cursor)).unwrap();
        assert_eq!(old.keys.len(), 7);
        assert_eq!(old.keys.last().unwrap().id, ready.id);
        assert!(old.next.is_none());
        assert!(store.keys(&other, Some(&cursor)).is_err());
    }
}
