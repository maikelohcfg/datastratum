use datastratum_credentials::{
    CredentialRef, CredentialStorage, CredentialVault, SecretValue, VaultError,
};
use uuid::Uuid;

fn test_value() -> SecretValue {
    // Unique disposable binary data exercises the byte-oriented API without logging test secrets.
    SecretValue::new(Uuid::new_v4().as_bytes().to_vec())
}

struct TestCredential<'a> {
    vault: &'a CredentialVault,
    reference: CredentialRef,
}

impl Drop for TestCredential<'_> {
    fn drop(&mut self) {
        // Also clean up the newly created test item if a later assertion fails.
        let _ = self.vault.remove(self.reference);
    }
}

fn assert_lifecycle(vault: &CredentialVault, reopen: Option<&CredentialVault>) {
    let first = test_value();
    let second = test_value();
    let reference = vault.create(&first).unwrap();
    let _cleanup = TestCredential { vault, reference };
    assert_eq!(
        reference.to_string().parse::<CredentialRef>().unwrap(),
        reference
    );
    let reader = reopen.unwrap_or(vault);
    assert!(reader.resolve(reference).unwrap().expose() == first.expose());
    vault.update(reference, &second).unwrap();
    assert!(reader.resolve(reference).unwrap().expose() == second.expose());
    assert!(reader.remove(reference).unwrap());
    assert_eq!(vault.resolve(reference).unwrap_err(), VaultError::Missing);
    assert_eq!(vault.update(reference, &first), Err(VaultError::Missing));
    assert!(!vault.remove(reference).unwrap());
}

#[test]
fn session_lifecycle_and_resolved_values_are_redacted() {
    let vault = CredentialVault::session_only();
    assert_eq!(vault.storage(), CredentialStorage::SessionOnly);
    assert!(!vault.native_accessible());
    let value = test_value();
    assert_eq!(format!("{value:?}"), "SecretValue([REDACTED])");
    assert_lifecycle(&vault, None);
}

#[test]
fn session_ends_when_the_vault_is_dropped() {
    let saved = {
        let vault = CredentialVault::session_only();
        let value = test_value();
        let first = vault.create(&value).unwrap();
        let second = vault.create(&value).unwrap();
        assert_ne!(first, second);
        assert_eq!(first.storage(), CredentialStorage::SessionOnly);
        first
    };
    assert_eq!(
        CredentialVault::session_only().resolve(saved).unwrap_err(),
        VaultError::Missing
    );
}

#[test]
fn concurrent_removers_observe_one_deletion() {
    let vault = CredentialVault::session_only();
    let reference = vault.create(&test_value()).unwrap();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| vault.remove(reference).unwrap());
        let second = scope.spawn(|| vault.remove(reference).unwrap());
        assert_ne!(first.join().unwrap(), second.join().unwrap());
    });
    assert_eq!(
        vault.update(reference, &test_value()),
        Err(VaultError::Missing)
    );
}

#[test]
fn references_cannot_select_another_service_or_storage_mode() {
    for invalid in [
        "",
        "github:account",
        "native:../../../credential",
        "session:00000000-0000-0000-0000-000000000000",
        "native:00000000-0000-4000-8000-00000000000A",
    ] {
        assert_eq!(
            invalid.parse::<CredentialRef>(),
            Err(VaultError::InvalidReference)
        );
    }
    let native = format!("native:{}", Uuid::new_v4()).parse().unwrap();
    let memory = CredentialVault::session_only();
    assert_eq!(
        memory.resolve(native).unwrap_err(),
        VaultError::WrongStorage
    );
    assert_eq!(
        memory.update(native, &test_value()),
        Err(VaultError::WrongStorage)
    );
    assert_eq!(memory.remove(native), Err(VaultError::WrongStorage));
}

#[test]
#[ignore = "uses one freshly generated and subsequently deleted native test credential"]
fn native_lifecycle() {
    let writer = CredentialVault::open_accessible_native().unwrap();
    let reader = CredentialVault::native().unwrap();
    assert_eq!(writer.storage(), CredentialStorage::Native);
    assert!(writer.native_accessible());
    assert_lifecycle(&writer, Some(&reader));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires GNOME Keyring, D-Bus, gdbus and Python in a disposable Linux account"]
fn isolated_secret_service_access() {
    const EXPECT: &str = "DATASTRATUM_TEST_PRIVATE_COLLECTION_STATE";
    match std::env::var(EXPECT).as_deref() {
        Ok(state @ ("unlocked" | "locked" | "missing")) => {
            let vault = CredentialVault::native().unwrap();
            assert_eq!(vault.native_accessible(), state == "unlocked");
            assert_eq!(
                CredentialVault::open_accessible_native().is_some(),
                state == "unlocked"
            );
        }
        Ok("unresponsive") => {
            let start = std::time::Instant::now();
            assert!(CredentialVault::open_accessible_native().is_none());
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
        }
        Err(std::env::VarError::NotPresent) => {
            let status = std::process::Command::new("python3")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/secret_service_access.py"
                ))
                .arg(std::env::current_exe().unwrap())
                .status()
                .unwrap();
            assert!(
                status.success(),
                "private Secret Service access checks failed"
            );
        }
        _ => panic!("invalid private keyring fixture state"),
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an isolated Linux session with no Secret Service"]
fn unavailable_secret_service_offers_explicit_session_mode() {
    assert!(CredentialVault::open_accessible_native().is_none());
    assert!(matches!(
        CredentialVault::native(),
        Err(VaultError::Unavailable)
    ));
    assert_lifecycle(&CredentialVault::session_only(), None);
}
