use super::*;
use tempfile::{TempDir, tempdir};

struct Fixture {
    dir: TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempdir().unwrap(),
        }
    }
    fn path(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(name)
    }
    fn select(&self, name: &str, mode: Intent) -> Result<Selection, Error> {
        Selection::capture(&self.path(name), &self.path("state"), mode)
    }
    fn populate(&self, name: &str) {
        let conn = Connection::open(self.path(name)).unwrap();
        conn.execute_batch("CREATE TABLE sample(value BLOB); INSERT INTO sample VALUES(X'00FF');")
            .unwrap();
    }
}

fn failure<T>(result: Result<T, Error>) -> Error {
    result.err().expect("expected a failure")
}

#[test]
fn actual_schema_access_and_receipt_are_file_bound() {
    let f = Fixture::new();
    f.populate("sample.sqlite");
    let before = fs::read(f.path("sample.sqlite")).unwrap();
    let selected = f.select("sample.sqlite", Intent::Open).unwrap();
    let session = selected.open(Access::ReadOnly).unwrap();
    assert_eq!(session.access(), Access::ReadOnly);
    assert_eq!(session.path(), f.path("sample.sqlite"));
    assert_eq!(session.version(), rusqlite::version());
    assert_eq!(session.size_at_open(), before.len() as u64);
    assert_eq!(
        session
            .db
            .query_row("SELECT value FROM sample", [], |r| r.get::<_, Vec<u8>>(0))
            .unwrap(),
        [0, 255]
    );
    assert_eq!(
        session
            .db
            .execute_batch("DELETE FROM sample")
            .unwrap_err()
            .sqlite_error()
            .unwrap()
            .extended_code,
        ffi::SQLITE_READONLY
    );
    session.close().unwrap();
    assert_eq!(fs::read(f.path("sample.sqlite")).unwrap(), before);
    let writable = selected.open(Access::ReadWrite).unwrap();
    writable.db.execute_batch("DELETE FROM sample").unwrap();
    writable.close().unwrap();
}

#[test]
fn creation_initializes_only_an_unoccupied_destination() {
    let f = Fixture::new();
    let selected = f.select("new.db", Intent::Create).unwrap();
    assert_eq!(
        failure(selected.open(Access::ReadOnly)).kind,
        Failure::Permission
    );
    assert!(!f.path("new.db").exists());
    let session = selected.open(Access::ReadWrite).unwrap();
    assert!(session.size_at_open() >= 512);
    assert_eq!(
        session
            .db
            .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    session.close().unwrap();
    let bytes = fs::read(f.path("new.db")).unwrap();
    assert!(bytes.starts_with(b"SQLite format 3\0"));
    assert_eq!(
        failure(selected.open(Access::ReadWrite)).kind,
        Failure::Occupied
    );
    assert_eq!(fs::read(f.path("new.db")).unwrap(), bytes);
    let race = f.select("race.db", Intent::Create).unwrap();
    fs::write(f.path("race.db"), b"original").unwrap();
    assert_eq!(
        failure(race.open(Access::ReadWrite)).kind,
        Failure::Occupied
    );
    assert_eq!(fs::read(f.path("race.db")).unwrap(), b"original");
}

#[test]
fn missing_and_invalid_files_are_distinguished() {
    let f = Fixture::new();
    assert_eq!(
        failure(f.select("missing.db", Intent::Open)).kind,
        Failure::Missing
    );
    assert!(!f.path("missing.db").exists());
    fs::write(f.path("invalid.db"), b"plain text is not a SQLite database").unwrap();
    let sel = f.select("invalid.db", Intent::Open).unwrap();
    let err = failure(sel.open(Access::ReadOnly));
    assert_eq!(err.kind, Failure::Invalid);
    assert_eq!(err.code, Some(ffi::SQLITE_NOTADB));
    assert!(!err.to_string().contains("invalid.db"));
}

#[test]
fn failed_initialization_preserves_the_reserved_file_for_inspection() {
    let f = Fixture::new();
    let sel = f.select("interrupted.db", Intent::Create).unwrap();
    let err = failure(sel.create_with(|file, _| {
        file.write_all(b"partial")?;
        Err(io::ErrorKind::Interrupted.into())
    }));
    assert_eq!(err.kind, Failure::CreateUncertain);
    assert_eq!(fs::read(f.path("interrupted.db")).unwrap(), b"partial");
    assert_eq!(failure(sel.open(Access::ReadWrite)).kind, Failure::Occupied);
}

#[test]
fn protects_private_files_sidecars_and_hardlink_aliases() {
    let f = Fixture::new();
    fs::create_dir(f.path("state")).unwrap();
    f.populate("state/profiles.db");
    fs::write(f.path("state/profiles.db-wal"), b"private").unwrap();
    for name in ["state/profiles.db", "state/profiles.db-wal"] {
        assert_eq!(
            failure(f.select(name, Intent::Open)).kind,
            Failure::Protected
        );
    }
    fs::hard_link(f.path("state/profiles.db"), f.path("outside.db")).unwrap();
    assert_eq!(
        failure(f.select("outside.db", Intent::Open)).kind,
        Failure::Protected
    );
    f.populate("public.db");
    fs::hard_link(f.path("state/profiles.db-wal"), f.path("public.db-journal")).unwrap();
    assert_eq!(
        failure(f.select("public.db", Intent::Open)).kind,
        Failure::Protected
    );
    assert_eq!(
        failure(f.select("state/new.db", Intent::Create)).kind,
        Failure::Protected
    );
}

#[cfg(unix)]
#[test]
fn identity_survives_renames_and_cannot_authorize_replacements() {
    let f = Fixture::new();
    f.populate("selected.db");
    let sel = f.select("selected.db", Intent::Open).unwrap();
    let session = sel.open(Access::ReadOnly).unwrap();
    fs::rename(f.path("selected.db"), f.path("moved.db")).unwrap();
    assert_eq!(failure(sel.open(Access::ReadWrite)).kind, Failure::Missing);
    f.populate("selected.db");
    assert_eq!(failure(sel.open(Access::ReadWrite)).kind, Failure::Changed);
    assert_eq!(failure(session.status()).kind, Failure::Changed);
    session.close().unwrap();
}

#[cfg(unix)]
#[test]
fn replacement_during_initialization_is_never_written_or_unlinked() {
    let f = Fixture::new();
    let sel = f.select("new.db", Intent::Create).unwrap();
    let err = failure(sel.create_with(|file, bytes| {
        fs::rename(f.path("new.db"), f.path("moved"))?;
        fs::write(f.path("new.db"), b"replacement")?;
        file.write_all(bytes)
    }));
    assert_eq!(err.kind, Failure::CreateUncertain);
    assert_eq!(fs::read(f.path("new.db")).unwrap(), b"replacement");
    assert!(
        fs::read(f.path("moved"))
            .unwrap()
            .starts_with(b"SQLite format 3\0")
    );
}

#[cfg(unix)]
#[test]
fn path_aliases_and_literal_uri_characters_are_checked() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    fs::create_dir(f.path("state")).unwrap();
    f.populate("state/application.db");
    symlink(f.path("state/application.db"), f.path("alias.db")).unwrap();
    assert_eq!(
        failure(f.select("alias.db", Intent::Open)).kind,
        Failure::Protected
    );
    symlink(f.path("state"), f.path("alias-folder")).unwrap();
    assert_eq!(
        failure(f.select("alias-folder/new.db", Intent::Create)).kind,
        Failure::Protected
    );
    let name = "file:local.db?mode=memory";
    f.select(name, Intent::Create)
        .unwrap()
        .open(Access::ReadWrite)
        .unwrap()
        .close()
        .unwrap();
    assert!(f.path(name).is_file());
    let sel = f.select("dest.db", Intent::Create).unwrap();
    symlink(f.path("state/application.db"), f.path("dest.db-wal")).unwrap();
    assert_eq!(
        failure(sel.open(Access::ReadWrite)).kind,
        Failure::Protected
    );
}

// Run in a fresh process to exercise the OS locking protocol. Connections in
// one process alone would only establish SQLite's in-process lock bookkeeping.
#[test]
fn external_writer_probe() {
    let Some(path) = std::env::var_os("DATASTRATUM_SQLITE_LOCK_FIXTURE") else {
        return;
    };
    let db = open_handle(Path::new(&path), Access::ReadWrite).unwrap();
    db.busy_timeout(std::time::Duration::ZERO).unwrap();
    let error = db.execute_batch("BEGIN IMMEDIATE").unwrap_err();
    assert_eq!(
        error.sqlite_error().unwrap().extended_code & 255,
        ffi::SQLITE_BUSY
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM sample", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn dropping_picker_pin_preserves_writer_locks_and_readers_see_committed_rows() {
    for mode in ["WAL", "DELETE"] {
        let f = Fixture::new();
        f.populate("locking.db");
        let path = fs::canonicalize(f.path("locking.db")).unwrap();
        let writer = open_handle(&path, Access::ReadWrite).unwrap();
        writer.pragma_update(None, "journal_mode", mode).unwrap();
        writer.execute_batch("INSERT INTO sample VALUES(X'C3'); BEGIN IMMEDIATE; INSERT INTO sample VALUES(X'AB');").unwrap();
        if mode == "WAL" {
            assert!(f.path("locking.db-wal").is_file());
        }
        let selection = f.select("locking.db", Intent::Open).unwrap();
        let reader = selection.open(Access::ReadOnly).unwrap();
        assert_eq!(
            reader
                .db
                .query_row("SELECT count(*) FROM sample", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        drop(selection);
        reader.close().unwrap();
        let probe = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::external_writer_probe"])
            .env("DATASTRATUM_SQLITE_LOCK_FIXTURE", &path)
            .output()
            .unwrap();
        assert!(
            probe.status.success(),
            "{} {}",
            String::from_utf8_lossy(&probe.stdout),
            String::from_utf8_lossy(&probe.stderr)
        );
        writer.execute_batch("COMMIT").unwrap();
        assert_eq!(
            writer
                .query_row("SELECT count(*) FROM sample", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
    }
}

#[test]
fn multiple_user_filenames_are_denied_and_retire_existing_sessions() {
    let f = Fixture::new();
    f.populate("source.db");
    let selected = f.select("source.db", Intent::Open).unwrap();
    let session = selected.open(Access::ReadOnly).unwrap();
    fs::hard_link(f.path("source.db"), f.path("another.db")).unwrap();
    assert_eq!(
        failure(f.select("another.db", Intent::Open)).kind,
        Failure::MultipleLinks
    );
    assert_eq!(
        failure(selected.open(Access::ReadWrite)).kind,
        Failure::MultipleLinks
    );
    assert_eq!(failure(session.status()).kind, Failure::MultipleLinks);
    session.close().unwrap();
}

#[cfg(unix)]
#[test]
fn external_target_of_private_database_symlink_is_protected() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    fs::create_dir(f.path("state")).unwrap();
    f.populate("actual.db");
    symlink(f.path("actual.db"), f.path("state/profiles.sqlite")).unwrap();
    assert_eq!(
        failure(f.select("actual.db", Intent::Open)).kind,
        Failure::Protected
    );
    assert_eq!(
        failure(f.select("actual.db-wal", Intent::Create)).kind,
        Failure::Protected
    );
}

#[cfg(unix)]
#[test]
fn replaced_path_between_sqlite_open_and_schema_admission_is_denied() {
    let f = Fixture::new();
    f.populate("binding.db");
    let selection = f.select("binding.db", Intent::Open).unwrap();
    let id = selection.existing.as_ref().unwrap().0;
    let handle = open_handle(&selection.loc.target, Access::ReadOnly).unwrap();
    fs::rename(f.path("binding.db"), f.path("original.db")).unwrap();
    f.populate("binding.db");
    assert_eq!(
        failure(Session::from_handle(
            selection.loc,
            id,
            Access::ReadOnly,
            handle
        ))
        .kind,
        Failure::Changed
    );
}

#[cfg(windows)]
#[test]
fn unusable_utf16_destination_is_rejected_before_creation() {
    use std::os::windows::ffi::OsStringExt;
    let f = Fixture::new();
    let dest = f.dir.path().join(std::ffi::OsString::from_wide(&[0xd800]));
    assert_eq!(
        failure(Selection::capture(&dest, &f.path("state"), Intent::Create)).kind,
        Failure::Invalid
    );
    assert!(!dest.exists());
}

#[test]
fn ordinary_writer_journals_can_disappear_during_session_status() {
    use std::sync::Barrier;
    let f = Fixture::new();
    fs::create_dir(f.path("state")).unwrap();
    f.populate("churn.db");
    f.populate("state/private.db");
    let session = f
        .select("churn.db", Intent::Open)
        .unwrap()
        .open(Access::ReadOnly)
        .unwrap();
    let public = Connection::open(f.path("churn.db")).unwrap();
    let private = Connection::open(f.path("state/private.db")).unwrap();
    for db in [&public, &private] {
        db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=OFF")
            .unwrap();
    }
    let start = Barrier::new(2);
    std::thread::scope(|threads| {
        let ready = &start;
        let writer = threads.spawn(move || {
            ready.wait();
            for i in 0..400 {
                for db in [&public, &private] {
                    db.execute("UPDATE sample SET value = ?1", [i]).unwrap();
                }
            }
        });
        start.wait();
        loop {
            session.status().unwrap();
            if writer.is_finished() {
                break;
            }
        }
        writer.join().unwrap();
    });
    session.status().unwrap();
    assert_eq!(
        session
            .db
            .query_row("SELECT value FROM sample", [], |r| r.get::<_, i32>(0))
            .unwrap(),
        399
    );
}
