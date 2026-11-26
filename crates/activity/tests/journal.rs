use datastratum_activity::{Action, Actor, Error, Journal};
use datastratum_core::{OperationContext, OperationState::*};
use rusqlite::Connection;
use uuid::Uuid;

#[test]
fn legacy_audit_events_upgrade_without_inventing_dispatch_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("activity.sqlite");
    let mut old = Journal::open(&path).unwrap();
    let past = old.begin(&ctx(), Actor::Desktop, Action::Sql).unwrap();
    old.transition(past, Queued, Running, None).unwrap();
    old.transition(past, Running, Failed, None).unwrap();
    drop(old);
    let legacy = Connection::open(&path).unwrap();
    legacy
        .execute_batch(
            "ALTER TABLE event DROP COLUMN verified_not_dispatched; PRAGMA user_version=1",
        )
        .unwrap();
    drop(legacy);
    let mut journal = Journal::open(&path).unwrap();
    assert!(
        journal
            .events(past)
            .unwrap()
            .iter()
            .all(|e| !e.verified_not_dispatched)
    );

    let recovered = ctx();
    let open = journal
        .begin(&recovered, Actor::Desktop, Action::Sql)
        .unwrap();
    journal.transition(open, Queued, Running, None).unwrap();
    journal
        .reconcile_closed_session(Uuid::parse_str(&recovered.session_id).unwrap())
        .unwrap();
    let terminal = journal.events(open).unwrap().pop().unwrap();
    assert_eq!(terminal.state, OutcomeUnknown);
    assert!(!terminal.verified_not_dispatched);

    let estimate = journal
        .begin(&ctx(), Actor::Desktop, Action::Estimate)
        .unwrap();
    assert!(
        journal
            .finish_without_dispatch(estimate, Queued, Failed)
            .is_err()
    );
    assert_eq!(journal.current(estimate).unwrap(), Some(Queued));
    let denied = journal.begin(&ctx(), Actor::Desktop, Action::Sql).unwrap();
    journal.transition(denied, Queued, Running, None).unwrap();
    assert!(
        journal
            .finish_without_dispatch(denied, Running, OutcomeUnknown)
            .is_err()
    );
    journal
        .finish_without_dispatch(denied, Running, Cancelled)
        .unwrap();
    drop(journal);
    let terminal = Journal::open(&path)
        .unwrap()
        .events(denied)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(terminal.state, Cancelled);
    assert!(terminal.verified_not_dispatched);
}

fn ctx() -> OperationContext {
    OperationContext {
        operation_id: Uuid::new_v4().to_string(),
        connection_id: Uuid::new_v4().to_string(),
        connection_revision: 4,
        session_id: Uuid::new_v4().to_string(),
    }
}

#[test]
fn durable_single_terminal_event_and_retention() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("activity.sqlite");
    let mut a = Journal::open(&file).unwrap();
    let mut b = Journal::open(&file).unwrap();
    let context = ctx();
    let id = a.begin(&context, Actor::Desktop, Action::Sql).unwrap();
    assert!(matches!(
        b.begin(&context, Actor::Desktop, Action::Sql),
        Err(Error::AlreadyRegistered)
    ));
    a.transition(id, Queued, Running, None).unwrap();
    assert_eq!(b.purge_finished_before(i64::MAX).unwrap(), 0);
    b.transition(id, Running, OutcomeUnknown, None).unwrap();
    assert!(matches!(
        a.transition(id, Running, Completed, Some(1)),
        Err(Error::Conflict)
    ));
    drop((a, b));
    let mut reopened = Journal::open(&file).unwrap();
    assert_eq!(reopened.current(id).unwrap(), Some(OutcomeUnknown));
    let events = reopened.events(id).unwrap();
    assert_eq!(
        events.iter().map(|e| e.state).collect::<Vec<_>>(),
        [Queued, Running, OutcomeUnknown]
    );
    assert_eq!(reopened.purge_finished_before(i64::MAX).unwrap(), 1);
    assert!(reopened.events(id).unwrap().is_empty());
}

#[test]
fn rejects_unrelated_database_and_nonopaque_identifiers() {
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join("user.sqlite");
    Connection::open(&other)
        .unwrap()
        .execute("CREATE TABLE sample(n INTEGER)", [])
        .unwrap();
    assert!(matches!(Journal::open(&other), Err(Error::WrongDatabase)));
    let db = Connection::open(&other).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    let mut journal = Journal::open(&dir.path().join("app.sqlite")).unwrap();
    let mut c = ctx();
    c.session_id = "unsafe diagnostic string".into();
    assert!(matches!(
        journal.begin(&c, Actor::Cli, Action::Metadata),
        Err(Error::InvalidContext)
    ));
}

#[test]
fn session_recovery_is_idempotent_and_preserves_other_active_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(&dir.path().join("activity.sqlite")).unwrap();
    let a = ctx();
    let mut b = ctx();
    b.session_id = a.session_id.clone();
    let c = ctx();
    let aid = journal.begin(&a, Actor::Desktop, Action::Sql).unwrap();
    let bid = journal.begin(&b, Actor::Desktop, Action::Metadata).unwrap();
    let cid = journal.begin(&c, Actor::Cli, Action::Metadata).unwrap();
    journal.transition(aid, Queued, Running, None).unwrap();
    journal.transition(cid, Queued, Running, None).unwrap();
    let ended = Uuid::parse_str(&a.session_id).unwrap();
    assert_eq!(journal.reconcile_closed_session(ended).unwrap(), 2);
    assert_eq!(journal.reconcile_closed_session(ended).unwrap(), 0);
    assert_eq!(journal.current(aid).unwrap(), Some(OutcomeUnknown));
    assert_eq!(journal.current(bid).unwrap(), Some(Cancelled));
    assert_eq!(journal.current(cid).unwrap(), Some(Running));
}

#[test]
fn a_failed_start_rolls_back_both_events_and_an_ended_lease_cannot_start_work() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("activity.sqlite");
    let mut journal = Journal::open(&path).unwrap();
    let lease = journal.register_session().unwrap();
    let mut operation = ctx();
    operation.session_id = lease.id().to_string();
    let id = Uuid::parse_str(&operation.operation_id).unwrap();
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_start BEFORE INSERT ON event WHEN NEW.state='running'
                      BEGIN SELECT RAISE(ABORT,'simulated journal write failure'); END",
    )
    .unwrap();
    assert!(
        journal
            .begin_running(&lease, &operation, Actor::Cli, Action::Metadata)
            .is_err()
    );
    assert_eq!(journal.current(id).unwrap(), None);
    assert!(journal.events(id).unwrap().is_empty());
    db.execute_batch("DROP TRIGGER fail_start").unwrap();
    journal.end_session(&lease).unwrap();
    assert!(matches!(
        journal.begin_running(&lease, &operation, Actor::Cli, Action::Metadata),
        Err(Error::Conflict)
    ));
}

#[test]
fn recovery_leaves_unregistered_history_intact_and_rejects_a_different_store_lease() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("activity.sqlite");
    let mut journal = Journal::open(&path).unwrap();
    let unowned = ctx();
    let id = journal
        .begin(&unowned, Actor::Cli, Action::Metadata)
        .unwrap();
    journal.transition(id, Queued, Running, None).unwrap();
    let other = Journal::open(&dir.path().join("other.sqlite")).unwrap();
    let lease = other.register_session().unwrap();
    let mut request = ctx();
    request.session_id = lease.id().to_string();
    assert!(matches!(
        journal.begin_running(&lease, &request, Actor::Cli, Action::Metadata),
        Err(Error::Conflict)
    ));
    drop(journal);
    assert_eq!(
        Journal::open(&path).unwrap().current(id).unwrap(),
        Some(Running)
    );
}

#[cfg(unix)]
#[test]
fn restores_private_mode_only_for_a_recognized_activity_database() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("activity.sqlite");
    let mut journal = Journal::open(&path).unwrap();
    let id = journal.begin(&ctx(), Actor::Cli, Action::Metadata).unwrap();
    drop(journal);
    let sessions = dir.path().join("activity.sqlite.sessions");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    fs::set_permissions(&sessions, fs::Permissions::from_mode(0o755)).unwrap();
    let reopened = Journal::open(&path).unwrap();
    assert_eq!(reopened.current(id).unwrap(), Some(Queued));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&sessions).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let unrelated = dir.path().join("notes.sqlite");
    Connection::open(&unrelated)
        .unwrap()
        .execute("CREATE TABLE notes (id INTEGER)", [])
        .unwrap();
    let empty = dir.path().join("unclaimed.sqlite");
    fs::write(&empty, []).unwrap();
    for file in [&unrelated, &empty] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
        let content = fs::read(file).unwrap();
        assert!(matches!(Journal::open(file), Err(Error::WrongDatabase)));
        assert_eq!(fs::read(file).unwrap(), content);
        assert_eq!(
            fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }
}
