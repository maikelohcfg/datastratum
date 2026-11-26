use datastratum_activity::{Error, HistoryProjection, Journal};
use datastratum_core::{
    EditorScope, EditorState, HistoryPolicy, HistoryStatementKind, OperationContext, OperationState,
};
use rusqlite::{Connection, params};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

struct Fixture {
    dir: tempfile::TempDir,
    journal: Journal,
    owner: Uuid,
    session: Uuid,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(&dir.path().join("activity.sqlite")).unwrap();
        Self {
            dir,
            journal,
            owner: Uuid::new_v4(),
            session: Uuid::new_v4(),
        }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    fn reopen(&self) -> Journal {
        Journal::open(&self.path("activity.sqlite")).unwrap()
    }
    fn enable(&self, revision: u32, days: u16) {
        self.journal
            .set_history_policy(
                self.owner,
                revision,
                HistoryPolicy {
                    enabled: true,
                    retention_days: days,
                },
            )
            .unwrap();
    }
    fn batch(&self, revision: u32, n: usize) -> Vec<OperationContext> {
        (0..n)
            .map(|_| OperationContext {
                operation_id: Uuid::new_v4().to_string(),
                connection_id: self.owner.to_string(),
                connection_revision: revision,
                session_id: self.session.to_string(),
            })
            .collect()
    }
    fn record(&mut self, revision: u32, n: usize, text: Option<&str>) -> Vec<Uuid> {
        let contexts = self.batch(revision, n);
        let ticket = self.journal.begin_editor_batch(&contexts).unwrap();
        self.journal
            .history_capture(ticket, EditorScope::All, || {
                (0..n).map(|_| projection(text)).collect()
            })
            .unwrap();
        contexts.into_iter().map(|c| id(&c)).collect()
    }
}

fn id(context: &OperationContext) -> Uuid {
    Uuid::parse_str(&context.operation_id).unwrap()
}
fn projection(text: Option<&str>) -> HistoryProjection {
    HistoryProjection {
        kind: HistoryStatementKind::Select,
        template: text.map(str::to_owned),
    }
}
fn contains(path: &Path, needle: &str) -> bool {
    fs::read(path)
        .unwrap()
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

#[test]
fn opt_in_is_private_and_historical_admissions_are_never_reconstructed() {
    let mut f = Fixture::new();
    let private = f.path("query-history.sqlite");
    assert_eq!(
        f.journal.history_policy(f.owner, 1).unwrap(),
        HistoryPolicy::default()
    );
    assert!(
        f.journal
            .history_list(f.owner, 1, None, 10)
            .unwrap()
            .entries
            .is_empty()
    );
    assert_eq!(f.journal.history_clear(f.owner, 1).unwrap(), 0);
    assert!(
        !f.journal
            .history_delete(f.owner, 1, Uuid::new_v4())
            .unwrap()
    );
    assert!(
        f.journal
            .history_detail(f.owner, 1, Uuid::new_v4())
            .unwrap()
            .is_none()
    );
    f.journal
        .set_history_policy(f.owner, 1, HistoryPolicy::default())
        .unwrap();
    assert!(!private.exists());
    let past = f.batch(1, 1);
    let ticket = f.journal.begin_editor_batch(&past).unwrap();
    f.enable(1, 7);
    f.journal
        .history_capture(ticket, EditorScope::Statement, || {
            panic!("projected pre-opt-in SQL")
        })
        .unwrap();
    assert!(
        f.journal
            .history_detail(f.owner, 1, id(&past[0]))
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        f.journal.begin_editor_batch(&past),
        Err(Error::AlreadyRegistered)
    ));

    let marker = "SELECT private_fixture_column FROM synthetic_history_fixture";
    let saved = f.record(1, 1, Some(marker))[0];
    let detail = f
        .journal
        .history_detail(f.owner, 1, saved)
        .unwrap()
        .unwrap();
    assert_eq!(detail.template.as_deref(), Some(marker));
    assert!(!format!("{detail:?}").contains(marker));
    assert!(!contains(&f.path("activity.sqlite"), marker));
    assert!(contains(&private, marker));
    assert!(f.journal.history_delete(f.owner, 1, saved).unwrap());
    assert!(!f.journal.history_delete(f.owner, 1, saved).unwrap());
    assert!(!contains(&private, marker));
    assert_eq!(
        f.journal.current(saved).unwrap(),
        Some(OperationState::Queued)
    );
    assert_eq!(
        f.reopen()
            .history_policy(f.owner, 1)
            .unwrap()
            .retention_days,
        7
    );
}

#[test]
fn live_audit_receipts_distinguish_never_started_cancellation_and_unknown() {
    use OperationState::*;
    let mut f = Fixture::new();
    f.enable(3, 30);
    let ids = f.record(3, 5, Some("SELECT :fixture_key"));
    for &index in &[0, 1, 3] {
        f.journal
            .transition(ids[index], Queued, Running, None)
            .unwrap();
    }
    f.journal
        .transition(ids[0], Running, Completed, Some(u64::MAX))
        .unwrap();
    f.journal
        .transition(ids[1], Running, OutcomeUnknown, None)
        .unwrap();
    f.journal
        .transition(ids[2], Queued, Cancelled, None)
        .unwrap();
    f.journal
        .transition(ids[3], Running, Cancelling, None)
        .unwrap();
    f.journal
        .transition(ids[3], Cancelling, Cancelled, None)
        .unwrap();
    let read = f.reopen();
    let page = read.history_list(f.owner, 3, None, 10).unwrap();
    assert!(page.next.is_none());
    for (index, state) in [
        EditorState::Completed,
        EditorState::OutcomeUnknown,
        EditorState::NotRun,
        EditorState::Cancelled,
        EditorState::Queued,
    ]
    .into_iter()
    .enumerate()
    {
        let entry = page
            .entries
            .iter()
            .find(|e| e.id == ids[index].to_string())
            .unwrap();
        let audit = read.events(ids[index]).unwrap();
        assert_eq!(entry.state, state);
        assert_eq!(
            (entry.started_at_ms, entry.updated_at_ms),
            (audit[0].timestamp_ms, audit.last().unwrap().timestamp_ms)
        );
        assert_eq!(entry.ordinal, index as u16 + 1);
        assert_eq!(entry.statement_count, 5);
        assert_eq!(entry.scope, EditorScope::All);
        assert_eq!(entry.session_id, f.session.to_string());
        assert_eq!(
            entry.affected_rows,
            (index == 0).then(|| u64::MAX.to_string())
        );
        assert!(entry.has_template);
    }
    assert!(!read.history_delete(f.owner, 4, ids[1]).unwrap());
    assert!(
        read.history_detail(Uuid::new_v4(), 3, ids[1])
            .unwrap()
            .is_none()
    );
    assert_eq!(read.history_clear(f.owner, 3).unwrap(), 5);
    assert_eq!(f.journal.current(ids[1]).unwrap(), Some(OutcomeUnknown));
    f.journal.transition(ids[4], Queued, Running, None).unwrap();
    f.journal
        .transition(ids[4], Running, Completed, Some(1))
        .unwrap();
    assert!(
        read.history_list(f.owner, 3, None, 10)
            .unwrap()
            .entries
            .is_empty()
    );
}

#[test]
fn clear_and_disable_racing_a_projection_do_not_resurrect_an_entry() {
    let mut f = Fixture::new();
    f.enable(2, 7);
    for disable in [false, true] {
        let contexts = f.batch(2, 2);
        let ticket = f.journal.begin_editor_batch(&contexts).unwrap();
        let owner = f.owner;
        let store = f.reopen();
        let (ready, started) = std::sync::mpsc::channel();
        let (finish, wait) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            let writer = threads.spawn(move || {
                store.history_capture(ticket, EditorScope::Selection, || {
                    ready.send(()).unwrap();
                    wait.recv().unwrap();
                    vec![
                        projection(Some("SELECT :first")),
                        projection(Some("SELECT :second")),
                    ]
                })
            });
            started.recv().unwrap();
            if disable {
                f.journal
                    .set_history_policy(owner, 2, HistoryPolicy::default())
                    .unwrap();
                f.enable(2, 7);
            } else {
                assert_eq!(f.journal.history_clear(owner, 2).unwrap(), 0);
            }
            finish.send(()).unwrap();
            writer.join().unwrap().unwrap();
        });
        for context in &contexts {
            assert_eq!(
                f.journal.current(id(context)).unwrap(),
                Some(OperationState::Queued)
            );
            assert!(
                f.journal
                    .history_detail(owner, 2, id(context))
                    .unwrap()
                    .is_none()
            );
        }
        assert!(matches!(
            f.journal.begin_editor_batch(&contexts),
            Err(Error::AlreadyRegistered)
        ));
    }
    let mut contexts = f.batch(2, 2);
    contexts[1].operation_id = contexts[0].operation_id.clone();
    assert!(matches!(
        f.journal.begin_editor_batch(&contexts),
        Err(Error::AlreadyRegistered)
    ));
    assert!(f.journal.current(id(&contexts[0])).unwrap().is_none());
    let two = f.batch(2, 2);
    let ticket = f.journal.begin_editor_batch(&two).unwrap();
    assert!(
        f.journal
            .history_capture(ticket, EditorScope::All, || vec![projection(None)])
            .is_err()
    );
    assert!(
        f.journal
            .history_list(f.owner, 2, None, 10)
            .unwrap()
            .entries
            .is_empty()
    );
}

#[test]
fn pagination_is_stable_across_insert_delete_and_cannot_cross_owners() {
    let mut f = Fixture::new();
    f.enable(1, 7);
    f.enable(2, 7);
    let ids = f.record(1, 5, None);
    let other = f.record(2, 1, None);
    let first = f.journal.history_list(f.owner, 1, None, 2).unwrap();
    assert_eq!(
        first
            .entries
            .iter()
            .map(|e| e.id.clone())
            .collect::<Vec<_>>(),
        [ids[4].to_string(), ids[3].to_string()]
    );
    let cursor = first.next.as_deref().unwrap();
    assert!(matches!(
        f.journal.history_list(f.owner, 2, Some(cursor), 2),
        Err(Error::HistoryCursor)
    ));
    assert!(matches!(
        f.journal.history_list(Uuid::new_v4(), 1, Some(cursor), 2),
        Err(Error::HistoryCursor)
    ));
    assert!(matches!(
        f.journal.history_list(f.owner, 1, None, 101),
        Err(Error::HistoryLimit)
    ));
    assert!(f.journal.history_delete(f.owner, 1, ids[3]).unwrap());
    let extra = f.record(1, 1, None)[0];
    let second = f
        .reopen()
        .history_list(f.owner, 1, Some(cursor), 3)
        .unwrap();
    assert!(second.next.is_none());
    assert_eq!(
        second
            .entries
            .iter()
            .map(|e| e.id.clone())
            .collect::<Vec<_>>(),
        [ids[2].to_string(), ids[1].to_string(), ids[0].to_string()]
    );
    assert_eq!(
        f.journal.history_list(f.owner, 1, None, 1).unwrap().entries[0].id,
        extra.to_string()
    );
    assert_eq!(f.journal.history_clear(f.owner, 1).unwrap(), 5);
    assert!(matches!(
        f.journal.history_list(f.owner, 1, Some(cursor), 2),
        Err(Error::HistoryCursor)
    ));
    assert!(
        f.journal
            .history_detail(f.owner, 2, other[0])
            .unwrap()
            .is_some()
    );
}

fn age(f: &Fixture, id: Uuid, days: i64) {
    let millis = days * 86_400_000;
    Connection::open(f.path("activity.sqlite"))
        .unwrap()
        .execute(
            "UPDATE event SET timestamp_ms=timestamp_ms-?2 WHERE operation_id=?1",
            params![id.to_string(), millis],
        )
        .unwrap();
    Connection::open(f.path("query-history.sqlite"))
        .unwrap()
        .execute(
            "UPDATE entry SET accepted_ms=accepted_ms-?2 WHERE id=?1",
            params![id.to_string(), millis],
        )
        .unwrap();
}

#[test]
fn shorter_retention_expires_entries_and_restart_cleans_superseded_revisions() {
    let mut f = Fixture::new();
    f.enable(1, 7);
    f.enable(2, 7);
    let old = f.record(1, 1, Some("SELECT :old"))[0];
    let current = f.record(2, 1, Some("SELECT :new"))[0];
    age(&f, old, 2);
    age(&f, current, 2);
    assert!(f.journal.history_detail(f.owner, 1, old).unwrap().is_some());
    f.enable(2, 1);
    assert!(
        f.journal
            .history_detail(f.owner, 2, current)
            .unwrap()
            .is_none()
    );
    assert!(f.journal.history_detail(f.owner, 1, old).unwrap().is_some());
    age(&f, old, 6);
    let _other = f.reopen();
    let private = Connection::open(f.path("query-history.sqlite")).unwrap();
    assert_eq!(
        private
            .query_row("SELECT count(*) FROM template", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        f.journal.current(old).unwrap(),
        Some(OperationState::Queued)
    );
    assert!(matches!(
        f.journal.set_history_policy(
            f.owner,
            2,
            HistoryPolicy {
                enabled: true,
                retention_days: 8
            }
        ),
        Err(Error::HistoryRetention)
    ));
}

#[test]
fn handling_missing_audit_and_oversize_templates_preserves_truthful_receipts() {
    let mut f = Fixture::new();
    f.enable(2, 7);
    let ids = f.record(2, 1, Some(&"x".repeat(16 * 1024 + 1)));
    let entry = f
        .journal
        .history_detail(f.owner, 2, ids[0])
        .unwrap()
        .unwrap();
    assert!(!entry.entry.has_template && entry.template.is_none());
    f.journal
        .transition(
            ids[0],
            OperationState::Queued,
            OperationState::Cancelled,
            None,
        )
        .unwrap();
    assert_eq!(f.journal.purge_finished_before(i64::MAX).unwrap(), 1);
    assert!(
        f.journal
            .history_detail(f.owner, 2, ids[0])
            .unwrap()
            .is_none()
    );
    assert!(
        f.journal
            .history_list(f.owner, 2, None, 5)
            .unwrap()
            .entries
            .is_empty()
    );
    let new = f.record(2, 1, None)[0];
    assert!(f.journal.history_detail(f.owner, 2, new).unwrap().is_some());
    let invalid = f.batch(2, 129);
    assert!(matches!(
        f.journal.begin_editor_batch(&invalid),
        Err(Error::InvalidContext)
    ));
    assert!(f.journal.current(id(&invalid[0])).unwrap().is_none());
}

#[test]
fn bounded_storage_retires_the_oldest_templates_and_metadata() {
    let mut f = Fixture::new();
    f.enable(1, 7);
    let body = "x".repeat(16384);
    let mut all = Vec::new();
    for _ in 0..5 {
        all.extend(f.record(1, 128, Some(&body)));
    }
    let private = Connection::open(f.path("query-history.sqlite")).unwrap();
    let bytes = || {
        private
            .query_row("SELECT coalesce(sum(body_bytes),0) FROM entry", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(bytes(), 8 * 1024 * 1024);
    assert!(
        f.journal
            .history_detail(f.owner, 1, all[0])
            .unwrap()
            .is_none()
    );
    let latest = *all.last().unwrap();
    assert!(
        f.journal
            .history_detail(f.owner, 1, latest)
            .unwrap()
            .is_some()
    );
    for _ in 0..8 {
        f.record(1, 128, None);
    }
    assert_eq!(
        private
            .query_row("SELECT count(*) FROM entry", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1000
    );
    assert_eq!(bytes(), 0);
    for revision in 2..=5 {
        f.enable(revision, 7);
        for _ in 0..8 {
            f.record(revision, 128, None);
        }
    }
    assert_eq!(
        private
            .query_row("SELECT count(*) FROM entry", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4096
    );
    assert!(fs::metadata(f.path("query-history.sqlite")).unwrap().len() <= 32 * 1024 * 1024);
}

#[test]
fn a_mismatched_restored_template_cannot_be_returned_in_a_detail() {
    let mut f = Fixture::new();
    f.enable(1, 7);
    let id = f.record(1, 1, Some("SELECT :key"))[0];
    let db = Connection::open(f.path("query-history.sqlite")).unwrap();
    db.execute(
        "UPDATE template SET body='SELECT' WHERE id=?1",
        [id.to_string()],
    )
    .unwrap();
    assert!(matches!(
        f.journal.history_detail(f.owner, 1, id),
        Err(Error::HistoryUnavailable)
    ));
    assert_eq!(f.journal.current(id).unwrap(), Some(OperationState::Queued));
}

#[test]
fn unrecognized_private_file_cannot_block_or_rewrite_native_audit() {
    let mut f = Fixture::new();
    let file = f.path("query-history.sqlite");
    let unrelated = Connection::open(&file).unwrap();
    unrelated
        .execute_batch("CREATE TABLE other(value); INSERT INTO other VALUES('unrelated')")
        .unwrap();
    drop(unrelated);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let before = fs::read(&file).unwrap();
    assert!(f.journal.history_policy(f.owner, 1).is_err());
    let contexts = f.batch(1, 1);
    let ticket = f.journal.begin_editor_batch(&contexts).unwrap();
    assert!(
        f.journal
            .history_capture(ticket, EditorScope::All, || panic!("unsafe projection"))
            .is_err()
    );
    assert_eq!(
        f.journal.current(id(&contexts[0])).unwrap(),
        Some(OperationState::Queued)
    );
    assert_eq!(fs::read(file).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn first_use_refuses_symlinked_shared_and_hard_linked_history() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Fixture::new();
    let private = f.path("query-history.sqlite");
    let decoy = f.path("decoy");
    fs::write(&decoy, []).unwrap();
    symlink(&decoy, &private).unwrap();
    assert!(
        f.journal
            .set_history_policy(
                f.owner,
                1,
                HistoryPolicy {
                    enabled: true,
                    retention_days: 7
                }
            )
            .is_err()
    );
    assert!(fs::read(&decoy).unwrap().is_empty());
    fs::remove_file(&private).unwrap();
    f.enable(1, 7);
    assert_eq!(
        fs::metadata(&private).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::hard_link(&private, f.path("other-link")).unwrap();
    assert!(f.journal.history_policy(f.owner, 1).is_err());
    fs::remove_file(f.path("other-link")).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(f.journal.history_policy(f.owner, 1).is_err());
}
