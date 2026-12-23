use datastratum_activity::{DraftError, Journal};
use datastratum_core::{MAX_PRIVATE_DRAFT_BYTES, PrivateDraftSummary};
use rusqlite::Connection;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use uuid::Uuid;

struct Fixture {
    dir: tempfile::TempDir,
    connection: Uuid,
    journal: Journal,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(&dir.path().join("activity.sqlite")).unwrap();
        Self {
            dir,
            connection: Uuid::new_v4(),
            journal,
        }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    fn reopen(&self) -> Journal {
        Journal::open(&self.path("activity.sqlite")).unwrap()
    }
    fn create(&self, revision: u32, source: &str) -> PrivateDraftSummary {
        let generation = self
            .journal
            .draft_create_generation(self.connection, revision)
            .unwrap();
        self.journal
            .draft_create(
                self.connection,
                revision,
                Uuid::new_v4(),
                generation,
                "Query 1",
                source,
            )
            .unwrap()
    }
}

fn id(summary: &PrivateDraftSummary) -> Uuid {
    summary.id.parse().unwrap()
}
fn contains(bytes: &[u8], needle: &str) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[test]
fn unopened_store_and_invalid_writes_leave_no_source_file() {
    let f = Fixture::new();
    let private = f.path("private-drafts.sqlite");
    let request = Uuid::new_v4();
    let j = &f.journal;
    assert!(j.draft_list(f.connection, 1).unwrap().is_empty());
    assert!(j.draft_earlier(f.connection, 2).unwrap().is_empty());
    assert_eq!(
        j.draft_load(f.connection, 1, request).unwrap_err(),
        DraftError::Missing
    );
    assert_eq!(
        j.draft_update(f.connection, 1, request, 1, "anything")
            .unwrap_err(),
        DraftError::Missing
    );
    j.draft_remove(f.connection, 1, request, 1).unwrap();
    let generation = j.draft_create_generation(f.connection, 1).unwrap();
    assert!(generation.is_nil());
    for label in ["", "   ", "Query\r1", "Query\u{202E}1", &"é".repeat(65)] {
        assert_eq!(
            j.draft_create(f.connection, 1, request, generation, label, "")
                .unwrap_err(),
            DraftError::Invalid
        );
    }
    let oversize = "é".repeat(MAX_PRIVATE_DRAFT_BYTES / 2 + 1);
    assert_eq!(
        j.draft_create(f.connection, 1, request, generation, "Query 1", &oversize)
            .unwrap_err(),
        DraftError::Limit
    );
    assert_eq!(
        j.draft_create(f.connection, 1, request, Uuid::new_v4(), "Query 1", "")
            .unwrap_err(),
        DraftError::Conflict
    );
    assert!(!private.exists());
}

#[test]
fn exact_incomplete_source_and_earlier_revisions_survive_restart_in_private_store_only() {
    let f = Fixture::new();
    let source = "/* draft-marker-45 */\r\nSELECT '🌵',\n :unbound FROM \0 -- unfinished\r\n";
    let j = &f.journal;
    let request = Uuid::new_v4();
    let saved = j
        .draft_create(
            f.connection,
            1,
            request,
            Uuid::nil(),
            "December report",
            source,
        )
        .unwrap();
    assert_ne!(id(&saved), request);
    assert_eq!(saved.version, 1);
    assert_eq!(saved.connection_revision, 1);
    assert!(saved.updated_at_ms > 0);
    assert_eq!(
        saved,
        j.draft_create(
            f.connection,
            1,
            request,
            Uuid::nil(),
            "December report",
            source
        )
        .unwrap()
    );
    assert_eq!(
        j.draft_create(
            f.connection,
            1,
            request,
            Uuid::nil(),
            "Another copy",
            source
        )
        .unwrap_err(),
        DraftError::Conflict
    );
    assert_eq!(
        j.draft_create(
            f.connection,
            1,
            request,
            Uuid::nil(),
            "December report",
            "different"
        )
        .unwrap_err(),
        DraftError::Conflict
    );
    let latest = f.create(2, "SELECT 'in current revision'");
    let other = Uuid::new_v4();
    j.draft_create(other, 1, request, Uuid::nil(), "Elsewhere", "other profile")
        .unwrap();
    let reopened = f.reopen();
    assert_eq!(reopened.draft_list(f.connection, 2).unwrap(), [latest]);
    assert_eq!(
        reopened.draft_earlier(f.connection, 2).unwrap().as_slice(),
        std::slice::from_ref(&saved)
    );
    assert!(reopened.draft_earlier(f.connection, 1).unwrap().is_empty());
    assert_eq!(
        reopened
            .draft_load(f.connection, 2, id(&saved))
            .unwrap_err(),
        DraftError::Missing
    );
    assert_eq!(
        reopened.draft_load(other, 1, id(&saved)).unwrap_err(),
        DraftError::Missing
    );
    let recovered = reopened.draft_load(f.connection, 1, id(&saved)).unwrap();
    assert_eq!(recovered.source.as_bytes(), source.as_bytes());
    assert_eq!(recovered.summary, saved);
    assert!(!format!("{recovered:?}").contains("December report"));
    assert!(!format!("{recovered:?}").contains("draft-marker-45"));
    assert!(!contains(
        &fs::read(f.path("activity.sqlite")).unwrap(),
        "draft-marker-45"
    ));
    assert!(!f.path("query-history.sqlite").exists());
    let private = f.path("private-drafts.sqlite");
    assert!(contains(&fs::read(&private).unwrap(), "draft-marker-45"));
    reopened
        .draft_remove(f.connection, 1, id(&saved), 1)
        .unwrap();
    assert!(!contains(&fs::read(&private).unwrap(), "draft-marker-45"));
}

#[test]
fn concurrent_first_creates_recover_one_copy_from_distinct_store_handles() {
    let f = Fixture::new();
    let barrier = Arc::new(Barrier::new(2));
    let request = Uuid::new_v4();
    let mut workers = Vec::new();
    for _ in 0..2 {
        let j = f.reopen();
        let start = barrier.clone();
        let connection = f.connection;
        workers.push(std::thread::spawn(move || {
            start.wait();
            j.draft_create(
                connection,
                1,
                request,
                Uuid::nil(),
                "Concurrent",
                "SELECT 'first'",
            )
        }));
    }
    let mut results = workers.into_iter().map(|w| w.join().unwrap().unwrap());
    let a = results.next().unwrap();
    assert_eq!(results.next().unwrap(), a);
    assert_eq!(f.journal.draft_list(f.connection, 1).unwrap(), [a]);
}

#[test]
fn a_save_waits_for_another_writer_instead_of_failing() {
    // Another process's save holds the store while its commit syncs to a slow disk,
    // longer than the 350 ms the store used to wait. The update waits for it and
    // then saves; it is not reported as unavailable.
    let f = Fixture::new();
    let saved = f.create(1, "initial");
    let holder = Connection::open(f.path("private-drafts.sqlite")).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(600));
        holder.execute_batch("COMMIT").unwrap();
    });
    let updated = f
        .journal
        .draft_update(f.connection, 1, id(&saved), 1, "edited")
        .unwrap();
    release.join().unwrap();
    assert_eq!(updated.version, 2);
    assert_eq!(
        f.journal
            .draft_load(f.connection, 1, id(&saved))
            .unwrap()
            .source,
        "edited"
    );
}

#[test]
fn concurrent_updates_and_delayed_creates_cannot_overwrite_or_resurrect() {
    let f = Fixture::new();
    let j = &f.journal;
    let request = Uuid::new_v4();
    let first = j
        .draft_create(f.connection, 1, request, Uuid::nil(), "Query 1", "initial")
        .unwrap();
    let old_id = id(&first);
    let barrier = Arc::new(Barrier::new(2));
    let mut workers = Vec::new();
    for text in ["first editor", "second editor"] {
        let j = f.reopen();
        let start = barrier.clone();
        let connection = f.connection;
        workers.push(std::thread::spawn(move || {
            start.wait();
            (text, j.draft_update(connection, 1, old_id, 1, text))
        }));
    }
    let mut results: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    results.sort_by_key(|(_, result)| result.is_err());
    let winner = results[0].1.as_ref().unwrap();
    assert_eq!(winner.version, 2);
    assert_eq!(results[1].1.as_ref().unwrap_err(), &DraftError::Conflict);
    assert_eq!(
        j.draft_load(f.connection, 1, old_id).unwrap().source,
        results[0].0
    );
    assert_eq!(
        &j.draft_update(f.connection, 1, old_id, 1, results[0].0)
            .unwrap(),
        winner
    );
    assert_eq!(
        j.draft_remove(f.connection, 1, old_id, 1).unwrap_err(),
        DraftError::Conflict
    );
    let latest = j.draft_update(f.connection, 1, old_id, 2, "").unwrap();
    assert_eq!(latest.version, 3);
    j.draft_remove(f.connection, 1, old_id, 3).unwrap();
    let generation = j.draft_create_generation(f.connection, 1).unwrap();
    assert_ne!(generation, Uuid::nil());
    j.draft_remove(f.connection, 1, old_id, 3).unwrap();
    assert_eq!(
        j.draft_create_generation(f.connection, 1).unwrap(),
        generation
    );
    assert_eq!(
        j.draft_create_generation(f.connection, 2).unwrap(),
        Uuid::nil()
    );
    assert_eq!(
        j.draft_create_generation(Uuid::new_v4(), 1).unwrap(),
        Uuid::nil()
    );
    assert_eq!(
        f.reopen()
            .draft_create(f.connection, 1, request, Uuid::nil(), "Query 1", "initial")
            .unwrap_err(),
        DraftError::Conflict
    );
    let replacement = j
        .draft_create(f.connection, 1, request, generation, "Query 1", "initial")
        .unwrap();
    assert_ne!(id(&replacement), old_id);
    assert_eq!(
        j.draft_create(f.connection, 1, request, Uuid::nil(), "Query 1", "initial")
            .unwrap_err(),
        DraftError::Conflict
    );
    assert_eq!(
        j.draft_update(f.connection, 1, old_id, 1, "old copy")
            .unwrap_err(),
        DraftError::Missing
    );
    j.draft_remove(f.connection, 1, old_id, 1).unwrap();
    assert_eq!(
        j.draft_load(f.connection, 1, id(&replacement))
            .unwrap()
            .source,
        "initial"
    );
}

#[test]
fn byte_limit_refuses_growth_without_eviction_and_shrinking_releases_capacity() {
    let f = Fixture::new();
    let full = "é".repeat(MAX_PRIVATE_DRAFT_BYTES / 2);
    let first = f.create(1, &full);
    for _ in 1..32 {
        f.create(1, &full);
    }
    let spare = f.create(1, "");
    let j = &f.journal;
    assert_eq!(
        j.draft_update(f.connection, 1, id(&spare), 1, "é")
            .unwrap_err(),
        DraftError::Limit
    );
    assert_eq!(
        j.draft_create(f.connection, 2, Uuid::new_v4(), Uuid::nil(), "Query", "é")
            .unwrap_err(),
        DraftError::Limit
    );
    assert_eq!(j.draft_list(f.connection, 1).unwrap().len(), 33);
    assert_eq!(
        j.draft_load(f.connection, 1, id(&spare)).unwrap().source,
        ""
    );
    assert_eq!(
        j.draft_load(f.connection, 1, id(&first)).unwrap().source,
        full
    );
    j.draft_update(f.connection, 1, id(&first), 1, "é").unwrap();
    j.draft_update(f.connection, 1, id(&spare), 1, "é").unwrap();
    assert!(fs::metadata(f.path("private-drafts.sqlite")).unwrap().len() <= 32 * 1024 * 1024);
}

#[test]
fn row_limits_remain_scoped_and_a_new_write_never_evicts_another_draft() {
    let f = Fixture::new();
    let j = &f.journal;
    for rev in 1..=4 {
        for _ in 0..64 {
            f.create(rev, "");
        }
        assert_eq!(
            j.draft_create(f.connection, rev, Uuid::new_v4(), Uuid::nil(), "65th", "")
                .unwrap_err(),
            DraftError::Limit
        );
        assert_eq!(j.draft_list(f.connection, rev).unwrap().len(), 64);
    }
    assert_eq!(j.draft_earlier(f.connection, 5).unwrap().len(), 256);
    assert_eq!(
        j.draft_create(Uuid::new_v4(), 1, Uuid::new_v4(), Uuid::nil(), "257th", "")
            .unwrap_err(),
        DraftError::Limit
    );
    let removed = j.draft_list(f.connection, 1).unwrap().pop().unwrap();
    j.draft_remove(f.connection, 1, id(&removed), removed.version)
        .unwrap();
    f.create(5, "new draft after removal");
    assert_eq!(j.draft_earlier(f.connection, 5).unwrap().len(), 255);
}

#[test]
fn unrelated_and_newer_databases_are_left_untouched() {
    let f = Fixture::new();
    let path = f.path("private-drafts.sqlite");
    let private = tempfile::NamedTempFile::new_in(f.dir.path()).unwrap();
    private.persist(&path).unwrap();
    let unrelated = Connection::open(&path).unwrap();
    unrelated
        .execute_batch(
            "CREATE TABLE something_else(data); INSERT INTO something_else VALUES('untouched')",
        )
        .unwrap();
    drop(unrelated);
    let before = fs::read(&path).unwrap();
    assert_eq!(
        f.journal.draft_list(f.connection, 1).unwrap_err(),
        DraftError::Unavailable
    );
    assert_eq!(
        f.journal
            .draft_create(
                f.connection,
                1,
                Uuid::new_v4(),
                Uuid::nil(),
                "Query",
                "source"
            )
            .unwrap_err(),
        DraftError::Unavailable
    );
    assert_eq!(before, fs::read(&path).unwrap());
    fs::remove_file(&path).unwrap();
    f.create(1, "old format");
    let db = Connection::open(&path).unwrap();
    db.pragma_update(None, "user_version", 2).unwrap();
    drop(db);
    let before = fs::read(&path).unwrap();
    assert_eq!(
        f.reopen().draft_list(f.connection, 1).unwrap_err(),
        DraftError::Unavailable
    );
    assert_eq!(before, fs::read(path).unwrap());
}

#[cfg(unix)]
#[test]
fn file_and_sqlite_sidecars_must_be_private_regular_files() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Fixture::new();
    let path = f.path("private-drafts.sqlite");
    let decoy = f.path("unrelated");
    fs::write(&decoy, b"untouched").unwrap();
    symlink(&decoy, &path).unwrap();
    assert_eq!(
        f.journal.draft_list(f.connection, 1).unwrap_err(),
        DraftError::Unavailable
    );
    fs::remove_file(&path).unwrap();
    f.create(1, "synthetic");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let link = f.path("private-drafts.sqlite-journal");
    symlink(&decoy, &link).unwrap();
    assert_eq!(
        f.journal.draft_list(f.connection, 1).unwrap_err(),
        DraftError::Unavailable
    );
    fs::remove_file(link).unwrap();
    let alias = f.path("other-link");
    fs::hard_link(&path, &alias).unwrap();
    assert_eq!(
        f.journal.draft_list(f.connection, 1).unwrap_err(),
        DraftError::Unavailable
    );
    fs::remove_file(alias).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(f.journal.draft_list(f.connection, 1).unwrap().len(), 1);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        f.journal.draft_list(f.connection, 1).unwrap_err(),
        DraftError::Unavailable
    );
    assert_eq!(fs::read(decoy).unwrap(), b"untouched");
}

#[test]
fn first_read_after_a_writer_process_dies_recovers_only_committed_text() {
    const ENV: &str = "DATASTRATUM_DRAFT_TEST_INTERRUPTED_WRITE";
    if let Some(path) = std::env::var_os(ENV) {
        let db = Connection::open(path).unwrap();
        db.execute_batch("PRAGMA cache_size=3; PRAGMA cache_spill=ON; BEGIN IMMEDIATE")
            .unwrap();
        db.execute(
            "UPDATE draft SET source=?1, version=2",
            ["unfinished-private-save-".repeat(16_000)],
        )
        .unwrap();
        // Exit with a dirty cache and a hot rollback journal. A Rust drop here
        // would roll the transaction back normally and miss the restart path.
        std::process::exit(0);
    }
    let f = Fixture::new();
    let source = "committed-private-draft-".repeat(16_000);
    let saved = f.create(1, &source);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "first_read_after_a_writer_process_dies_recovers_only_committed_text",
        ])
        .env(ENV, f.path("private-drafts.sqlite"))
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let rollback = f.path("private-drafts.sqlite-journal");
    let bytes = fs::read(&rollback).unwrap();
    assert_eq!(
        &bytes[..8],
        &[0xD9, 0xD5, 0x05, 0xF9, 0x20, 0xA1, 0x63, 0xD7]
    );
    let recovered = f.reopen().draft_load(f.connection, 1, id(&saved)).unwrap();
    assert_eq!(recovered.summary, saved);
    assert_eq!(recovered.source, source);
    assert!(!rollback.exists());
}
