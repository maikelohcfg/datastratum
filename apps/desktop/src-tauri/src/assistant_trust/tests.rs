//! A revocation must survive a crash at every step and a repeated application.
//! Dropping the store releases its ownership lock, which stands in for the process
//! ending; opening it again is the next start.
use super::store::TrustStore;
use datastratum_assistant_endpoint::{AccessRecord, FamilyRecord, Store, Trust};
use std::path::Path;

const A: &str = "0123456789abcdef0123456789abcdef";
const B: &str = "fedcba9876543210fedcba9876543210";

pub(super) fn record(id: &str) -> FamilyRecord {
    FamilyRecord {
        id: id.into(),
        client_id: "dsc-0011".into(),
        client_name: "Codex".into(),
        trust: Trust::UntilRevoked,
        resource: "http://127.0.0.1:47123/mcp".into(),
        created: 1,
        expires: None,
        refresh: "11".repeat(32),
        superseded: Vec::new(),
        rotated: None,
        access: vec![AccessRecord {
            digest: "22".repeat(32),
            expires: 900,
        }],
        revoked: false,
    }
}

fn revoked(id: &str) -> FamilyRecord {
    FamilyRecord {
        revoked: true,
        ..record(id)
    }
}

fn open(dir: &Path) -> TrustStore {
    TrustStore::open(dir).unwrap()
}

fn ids(store: &TrustStore) -> Vec<String> {
    store.load().unwrap().into_iter().map(|r| r.id).collect()
}

/// Two live families stored, then the process "ends".
fn two_families(dir: &Path) {
    let store = open(dir);
    store.save(&record(A)).unwrap();
    store.save(&record(B)).unwrap();
}

#[test]
fn records_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    let store = open(dir.path());
    assert_eq!(ids(&store), [A, B]);
    assert_eq!(store.load().unwrap()[0], record(A));
}

#[test]
fn a_completed_revocation_stays_revoked() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    {
        let store = open(dir.path());
        // The order the endpoint uses: the revoked marker, then the removal.
        store.save(&revoked(A)).unwrap();
        store.remove(A).unwrap();
        assert_eq!(store.pending_revocations().unwrap(), 0);
    }
    let store = open(dir.path());
    assert_eq!(ids(&store), [B]);
}

#[test]
fn a_crash_after_the_journal_entry_ends_revoked() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    {
        let store = open(dir.path());
        // The entry is written; the database still holds the live record.
        store.journal().add(A).unwrap();
        assert!(!store.row(A).unwrap().revoked);
    }
    let store = open(dir.path());
    assert_eq!(ids(&store), [B]);
    assert!(store.row(A).is_none());
    assert_eq!(store.pending_revocations().unwrap(), 0);
}

#[test]
fn a_crash_after_the_marker_ends_revoked() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    {
        let store = open(dir.path());
        store.save(&revoked(A)).unwrap();
        assert!(store.row(A).unwrap().revoked);
    }
    let store = open(dir.path());
    assert_eq!(ids(&store), [B]);
    assert!(store.row(A).is_none());
}

#[test]
fn a_crash_after_the_delete_before_the_entry_is_cleared_ends_revoked() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    {
        let store = open(dir.path());
        store.journal().add(A).unwrap();
        store.delete_row(A);
        assert_eq!(store.pending_revocations().unwrap(), 1);
    }
    let store = open(dir.path());
    assert_eq!(ids(&store), [B]);
    assert_eq!(store.pending_revocations().unwrap(), 0);
}

#[test]
fn applying_a_revocation_twice_does_no_harm() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    let store = open(dir.path());
    store.save(&revoked(A)).unwrap();
    store.save(&revoked(A)).unwrap();
    assert_eq!(store.pending_revocations().unwrap(), 1);
    assert_eq!(ids(&store), [B]);
    assert_eq!(ids(&store), [B]);
    store.remove(A).unwrap();
    store.remove(A).unwrap();
    // An entry for a family that has no row any more is applied and cleared.
    store.journal().add(A).unwrap();
    assert_eq!(ids(&store), [B]);
    assert_eq!(store.pending_revocations().unwrap(), 0);
}

#[test]
fn a_family_being_revoked_is_never_written_back_as_live() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    let store = open(dir.path());
    store.save(&revoked(A)).unwrap();
    assert!(store.save(&record(A)).is_err());
    assert!(store.row(A).unwrap().revoked);
}

/// A save that started before the revocation can finish after the row and its journal
/// entry are gone. It must not bring the family back.
#[test]
fn a_removed_family_is_never_saved_again() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    let store = open(dir.path());
    store.mark_revoked(A).unwrap();
    store.remove(A).unwrap();
    assert_eq!(store.pending_revocations().unwrap(), 0);
    assert!(store.save(&record(A)).is_err());
    assert!(store.row(A).is_none());
    store.save(&record(B)).unwrap();
    drop(store);
    assert_eq!(ids(&open(dir.path())), [B]);
}

#[test]
fn an_unreadable_journal_starts_no_trust() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    std::fs::write(
        dir.path()
            .join("assistant-trust")
            .join("revocations.journal"),
        "not an id\n",
    )
    .unwrap();
    let store = open(dir.path());
    assert!(store.load().is_err());
    assert!(store.save(&record(A)).is_err());
}

#[test]
fn an_unreadable_record_starts_no_trust() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    {
        let db =
            rusqlite::Connection::open(dir.path().join("assistant-trust").join("trust.sqlite"))
                .unwrap();
        db.execute("UPDATE families SET record='{}' WHERE id=?1", [B])
            .unwrap();
    }
    let store = open(dir.path());
    assert!(store.load().is_err());
}

#[test]
fn one_process_owns_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let _first = open(dir.path());
    assert!(TrustStore::open(dir.path()).is_err());
}

#[cfg(unix)]
#[test]
fn files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    let store = open(dir.path());
    store.save(&revoked(A)).unwrap();
    let base = dir.path().join("assistant-trust");
    for name in ["trust.sqlite", "revocations.journal"] {
        let mode = std::fs::metadata(base.join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{name}");
    }
    let mode = std::fs::metadata(&base).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0);
}

#[test]
fn a_mark_alone_makes_the_revocation_durable() {
    let dir = tempfile::tempdir().unwrap();
    two_families(dir.path());
    {
        let store = open(dir.path());
        store.mark_revoked(A).unwrap();
        // The row is untouched, but no live save of the family is accepted any more.
        assert!(!store.row(A).unwrap().revoked);
        assert!(store.save(&record(A)).is_err());
    }
    let store = open(dir.path());
    assert_eq!(ids(&store), [B]);
}

#[test]
fn the_database_syncs_fully() {
    let dir = tempfile::tempdir().unwrap();
    // The pragma is per connection: check the store's own.
    assert!(open(dir.path()).full_sync());
}

#[cfg(target_os = "macos")]
#[test]
fn trust_is_excluded_from_backups() {
    let dir = tempfile::tempdir().unwrap();
    let _store = open(dir.path());
    // The temporary directory is excluded by the system anyway, so check the sticky
    // exclusion that kCFURLIsExcludedFromBackupKey stores with the directory itself.
    let out = std::process::Command::new("/usr/bin/xattr")
        .arg("-p")
        .arg("com.apple.metadata:com_apple_backup_excludeItem")
        .arg(dir.path().join("assistant-trust"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
