use datastratum_core::{ProfileEnvironment, ProfileFields, ProfileStorage};
use datastratum_credentials::{CredentialRef, CredentialVault, SecretValue, VaultError};
use datastratum_profiles::{Error, ProfileStore};
use std::fs;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn settings() -> ProfileFields {
    ProfileFields {
        name: "Local test".into(),
        environment: ProfileEnvironment::Development,
        host: "127.0.0.1".into(),
        port: 5432,
        database: "fixture".into(),
        username: "reader".into(),
        storage: ProfileStorage::Native,
        transport: None,
        authentication: None,
        credential_scope: None,
        ssh: None,
        mongo: None,
        key: None,
        mysql: None,
        sqlserver: None,
    }
}

#[test]
fn adoption_requires_the_correct_live_reservation_and_commits_with_the_profile() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut owner = ProfileStore::open(&path).unwrap();
    let mut second = ProfileStore::open(&path).unwrap();
    let mut other = ProfileStore::open(&dir.path().join("other.sqlite")).unwrap();
    let reserved = owner.reserve_native().unwrap();
    let reference = reserved.reference();
    assert!(second.adopted_native(reference).unwrap().is_none());
    let session: CredentialRef = format!("session:{}", uuid::Uuid::new_v4()).parse().unwrap();
    assert!(matches!(
        second.adopted_native(session),
        Err(Error::CredentialTarget)
    ));
    assert!(matches!(
        second.reserve_native(),
        Err(Error::ReservationBusy)
    ));
    assert!(second.pending_native_cleanup(10).unwrap().is_empty());
    assert!(matches!(
        second.save(None, settings(), Some(reference)),
        Err(Error::CredentialInUse)
    ));
    assert!(matches!(
        other.save_reserved(None, settings(), &reserved),
        Err(Error::CredentialTarget)
    ));
    let baseline = second.save(None, settings(), None).unwrap().profile;
    assert!(matches!(
        owner.save_reserved(Some((baseline.id, 99)), settings(), &reserved),
        Err(Error::RevisionConflict)
    ));
    let confirmed = owner
        .save_reserved(Some((baseline.id, 1)), settings(), &reserved)
        .unwrap();
    assert_eq!(confirmed.profile.credential, Some(reference));
    let adoption = second.adopted_native(reference).unwrap().unwrap();
    assert_eq!((adoption.id, adoption.revision), (baseline.id, 2));
    assert_eq!(adoption.fields, settings());
    assert!(matches!(
        owner.save_reserved(None, settings(), &reserved),
        Err(Error::CredentialInUse)
    ));
    drop(reserved);
    assert!(second.pending_native_cleanup(10).unwrap().is_empty());
    assert_eq!(second.get(baseline.id).unwrap().credential, Some(reference));
    let abandoned = owner.reserve_native().unwrap();
    let failed = abandoned.reference();
    drop(abandoned);
    assert_eq!(second.pending_native_cleanup(10).unwrap(), [failed]);
    assert!(second.adopted_native(failed).unwrap().is_none());
    assert!(matches!(
        owner.save(None, settings(), Some(failed)),
        Err(Error::CredentialInUse)
    ));
    assert_eq!(second.get(baseline.id).unwrap().credential, Some(reference));
    second.mark_native_removed(failed).unwrap();
    assert!(second.pending_native_cleanup(10).unwrap().is_empty());
    let collision = owner.reserve_native().unwrap();
    let occupied = collision.reference();
    owner.discard_unwritten(&collision).unwrap();
    drop(collision);
    assert!(second.pending_native_cleanup(10).unwrap().is_empty());
    assert!(matches!(
        second.save(None, settings(), Some(occupied)),
        Err(Error::CredentialInUse)
    ));
}

struct Holder(Child);

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn crashed_writer_becomes_reclaimable_and_live_writer_remains_protected() {
    const SIGNAL: &str = "DATASTRATUM_PROFILE_RESERVATION_TEST_DIR";
    if let Some(dir) = std::env::var_os(SIGNAL) {
        let dir = std::path::PathBuf::from(dir);
        let mut store = ProfileStore::open(&dir.join("profiles.sqlite")).unwrap();
        let reservation = store.reserve_native().unwrap();
        fs::write(dir.join("ready"), reservation.reference().to_string()).unwrap();
        std::io::stdin().read_exact(&mut [0]).unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("profiles.sqlite");
    let mut first = ProfileStore::open(&file).unwrap();
    let holder = Holder(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crashed_writer_becomes_reclaimable_and_live_writer_remains_protected",
            ])
            .env(SIGNAL, dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let reference: CredentialRef = loop {
        if let Ok(file) = fs::read_to_string(dir.path().join("ready"))
            && let Ok(reference) = file.parse()
        {
            break reference;
        }
        assert!(
            Instant::now() < deadline,
            "reservation writer did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(matches!(
        first.reserve_native(),
        Err(Error::ReservationBusy)
    ));
    assert!(
        ProfileStore::open(&file)
            .unwrap()
            .pending_native_cleanup(10)
            .unwrap()
            .is_empty()
    );
    drop(holder);
    let mut next = ProfileStore::open(&file).unwrap();
    // The writer has exited. Unix releases its lock with the process; Windows
    // releases a terminated process's file locks some time later, so look again
    // for a bounded time there. On Unix the first look must already see it.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut looks = 0;
    let pending = loop {
        looks += 1;
        let pending = next.pending_native_cleanup(10).unwrap();
        if !pending.is_empty() || Instant::now() >= deadline {
            break pending;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(pending, [reference]);
    #[cfg(unix)]
    assert_eq!(looks, 1);
    assert!(matches!(
        next.save(None, settings(), Some(reference)),
        Err(Error::CredentialInUse)
    ));
    assert_eq!(next.pending_native_cleanup(10).unwrap(), [reference]);
    next.mark_native_removed(reference).unwrap();
    assert!(next.pending_native_cleanup(10).unwrap().is_empty());
}

struct DisposableNative<'a> {
    vault: &'a CredentialVault,
    reference: CredentialRef,
}

impl Drop for DisposableNative<'_> {
    fn drop(&mut self) {
        let _ = self.vault.remove(self.reference);
    }
}

#[test]
#[ignore = "creates and removes two fresh disposable items in the native OS credential vault"]
fn native_vault_items_follow_adoption_and_abandoned_write_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let vault = CredentialVault::native().unwrap();
    let secret = SecretValue::new(uuid::Uuid::new_v4().as_bytes().to_vec());
    let active = store.reserve_native().unwrap();
    let preserved = active.reference();
    vault.create_at(preserved, &secret).unwrap();
    let _clean_active = DisposableNative {
        vault: &vault,
        reference: preserved,
    };
    let profile = store
        .save_reserved(None, settings(), &active)
        .unwrap()
        .profile;
    drop(active);
    let draft = store.reserve_native().unwrap();
    let abandoned = draft.reference();
    vault.create_at(abandoned, &secret).unwrap();
    let _clean_draft = DisposableNative {
        vault: &vault,
        reference: abandoned,
    };
    drop((draft, store));

    let mut reopened = ProfileStore::open(&path).unwrap();
    assert_eq!(reopened.pending_native_cleanup(10).unwrap(), [abandoned]);
    assert!(vault.remove(abandoned).unwrap());
    reopened.mark_native_removed(abandoned).unwrap();
    assert_eq!(vault.resolve(abandoned).unwrap_err(), VaultError::Missing);
    assert!(vault.resolve(preserved).unwrap().expose() == secret.expose());
    assert_eq!(
        reopened.get(profile.id).unwrap().credential,
        Some(preserved)
    );
    let mut changed = settings();
    changed.username = "second reader".into();
    reopened.save(Some((profile.id, 1)), changed, None).unwrap();
    assert_eq!(reopened.pending_native_cleanup(10).unwrap(), [preserved]);
    assert!(vault.remove(preserved).unwrap());
    reopened.mark_native_removed(preserved).unwrap();
    assert!(reopened.pending_native_cleanup(10).unwrap().is_empty());
}
