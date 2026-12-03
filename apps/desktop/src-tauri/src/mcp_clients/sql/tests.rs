use super::*;
use datastratum_core::{
    Column, RestrictedIdentity, RestrictedReadErrorKind, RestrictedReadResult, Value,
};

fn peer(n: u8) -> Peer {
    Peer {
        session: format!("{n:032x}"),
        label: "SQL test client".into(),
        bridge_key: format!("{n:064x}"),
        client_key: None,
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    r: Registry,
    clock: Clock,
    now: Now,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let r = Registry::open(dir.path()).unwrap();
        let clock = Clock::new();
        let now = clock.now().unwrap();
        Self {
            _dir: dir,
            r,
            clock,
            now,
        }
    }
    /// Pair a bridge session and return (client id, session).
    fn client(&mut self, n: u8) -> (String, String) {
        let p = peer(n);
        let Pairing::Code(code) = self.r.opened(&self.clock, self.now, &p).unwrap() else {
            panic!("fresh pairing expected")
        };
        let id = self
            .r
            .pairs
            .values()
            .find(|s| s.session == p.session)
            .unwrap()
            .view
            .id
            .clone();
        self.r.confirm(&id, &code).unwrap();
        (id, p.session)
    }
    fn review(
        &mut self,
        client: &str,
        session: &str,
        owner: Uuid,
        environment: ProfileEnvironment,
        identity: RestrictedIdentity,
    ) -> String {
        let grantable = !identity.superuser
            && !identity.reads_other_sessions
            && (environment != ProfileEnvironment::Production
                || self.r.production_enabled(owner, 1));
        let view = McpSqlReview {
            id: new_id(),
            client_id: client.into(),
            connection_id: owner.to_string(),
            connection_revision: 1,
            connection_name: "orders".into(),
            environment,
            identity,
            warnings: vec![],
            grantable,
        };
        self.r
            .insert_sql_review(
                view,
                session.into(),
                owner,
                "authority".into(),
                RestrictedEngine::Postgresql,
            )
            .id
    }
    fn grant(&mut self, client: &str, review: &str, automatic: bool) -> Result<String> {
        self.r.grant_sql(
            client,
            review,
            15,
            RestrictedReadCaps::default(),
            automatic,
            false,
            &self.clock,
            self.now,
        )
    }
    fn admit(&mut self, session: &str, grant: &str) -> Result<Admitted> {
        self.r.admit_sql(
            session,
            grant,
            RestrictedOperation::Execute,
            "SELECT id FROM orders",
            &self.clock,
            self.now,
        )
    }
    fn later(&self, minutes: u64) -> Now {
        Now {
            wall: self.now.wall + minutes * 60_000,
            ticks: self.now.ticks + minutes * 60_000,
        }
    }
}

fn reader() -> RestrictedIdentity {
    RestrictedIdentity {
        engine: RestrictedEngine::Postgresql,
        server_version: "16.16".into(),
        database: "app".into(),
        login: "ds_reader".into(),
        role: "ds_reader".into(),
        superuser: false,
        can_write: false,
        write_privileges: vec![],
        assumable_roles: vec![],
        signals_sessions: false,
        reads_other_sessions: false,
    }
}

fn rows() -> RestrictedOutput {
    RestrictedOutput::Rows(RestrictedReadResult {
        columns: vec![Column {
            name: "id".into(),
            native_type: "bigint".into(),
        }],
        rows: vec![vec![Value::Int64("9007199254740993".into())]],
        row_count: 1,
        truncated: None,
        encoded_bytes: 33,
        elapsed_ms: 1,
    })
}

fn refused() -> RestrictedReadError {
    RestrictedReadError::native(
        Some("25006".into()),
        None,
        "cannot execute INSERT in a read-only transaction",
    )
}

fn status(payload: &str) -> String {
    serde_json::from_str::<serde_json::Value>(payload).unwrap()["status"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn grants_refuse_superusers_unacknowledged_writers_and_unenabled_production() {
    let mut f = Fixture::new();
    let (client, session) = f.client(1);
    let owner = Uuid::new_v4();
    let superuser = RestrictedIdentity {
        superuser: true,
        ..reader()
    };
    let review = f.review(
        &client,
        &session,
        owner,
        ProfileEnvironment::Staging,
        superuser,
    );
    assert!(
        f.grant(&client, &review, false)
            .unwrap_err()
            .contains("superuser")
    );

    let monitor = RestrictedIdentity {
        reads_other_sessions: true,
        ..reader()
    };
    let review = f.review(
        &client,
        &session,
        owner,
        ProfileEnvironment::Staging,
        monitor,
    );
    assert!(
        f.grant(&client, &review, false)
            .unwrap_err()
            .contains("other accounts' statements")
    );

    let writer = RestrictedIdentity {
        can_write: true,
        write_privileges: vec!["INSERT ON public.orders".into()],
        ..reader()
    };
    let review = f.review(
        &client,
        &session,
        owner,
        ProfileEnvironment::Staging,
        writer,
    );
    assert!(
        f.grant(&client, &review, false)
            .unwrap_err()
            .contains("write")
    );
    f.r.grant_sql(
        &client,
        &review,
        15,
        RestrictedReadCaps::default(),
        false,
        true,
        &f.clock,
        f.now,
    )
    .unwrap();

    let production = Uuid::new_v4();
    let review = f.review(
        &client,
        &session,
        production,
        ProfileEnvironment::Production,
        reader(),
    );
    assert!(
        f.grant(&client, &review, false)
            .unwrap_err()
            .contains("production")
    );
    f.r.set_sql_production(production, 1, true).unwrap();
    let review = f.review(
        &client,
        &session,
        production,
        ProfileEnvironment::Production,
        reader(),
    );
    let grant = f.grant(&client, &review, false).unwrap();
    assert!(f.admit(&session, &grant).is_ok());
    // Disabling production access revokes the grant and its undelivered results.
    f.r.set_sql_production(production, 1, false).unwrap();
    assert_eq!(f.r.sql.grants[&grant].view.status, "revoked");
    assert!(f.r.sql.results.iter().all(|e| e.view.status == "withdrawn"));
    assert!(f.admit(&session, &grant).is_err());

    // Invalid durations and caps never create a grant.
    let review = f.review(
        &client,
        &session,
        Uuid::new_v4(),
        ProfileEnvironment::Development,
        reader(),
    );
    assert!(
        f.r.grant_sql(
            &client,
            &review,
            30,
            RestrictedReadCaps::default(),
            false,
            false,
            &f.clock,
            f.now
        )
        .is_err()
    );
    let wide = RestrictedReadCaps {
        max_rows: 201,
        ..Default::default()
    };
    assert!(
        f.r.grant_sql(&client, &review, 15, wide, false, false, &f.clock, f.now)
            .is_err()
    );
}

#[test]
fn expired_revoked_and_foreign_grants_are_refused() {
    let mut f = Fixture::new();
    let (client, session) = f.client(1);
    let (other, other_session) = f.client(2);
    let owner = Uuid::new_v4();
    let review = f.review(
        &client,
        &session,
        owner,
        ProfileEnvironment::Development,
        reader(),
    );
    // A review belongs to the client that requested it.
    assert!(f.grant(&other, &review, false).is_err());
    let grant = f.grant(&client, &review, false).unwrap();
    // One grant per connection and client session.
    let again = f.review(
        &client,
        &session,
        owner,
        ProfileEnvironment::Development,
        reader(),
    );
    assert!(f.grant(&client, &again, false).is_err());

    // Another client's session cannot present this grant.
    assert_eq!(
        f.admit(&other_session, &grant).err().as_deref(),
        Some(CHANGED)
    );
    assert!(f.admit(&session, &new_id()).is_err());
    let _ = other;

    // Expiry: both clocks must still be inside the deadline.
    let admitted = f.admit(&session, &grant).unwrap();
    let later = f.later(16);
    assert!(
        f.r.admit_sql(
            &session,
            &grant,
            RestrictedOperation::Execute,
            "SELECT 1",
            &f.clock,
            later
        )
        .is_err()
    );
    // A statement that finishes after expiry is withdrawn, not released.
    assert!(
        f.r.finish_sql(&session, &admitted, Ok(rows()), &f.clock, later)
            .is_err()
    );
    f.r.prune(&f.clock, later).unwrap();
    assert_eq!(f.r.sql.grants[&grant].view.status, "expired");
    assert!(
        *admitted.cancel.borrow(),
        "expiry cancels running statements"
    );

    // Revocation stops pending deliveries and signals running statements.
    let review = f.review(
        &client,
        &session,
        Uuid::new_v4(),
        ProfileEnvironment::Development,
        reader(),
    );
    let grant = f.grant(&client, &review, false).unwrap();
    let pending = f.admit(&session, &grant).unwrap();
    let answer =
        f.r.finish_sql(&session, &pending, Ok(rows()), &f.clock, f.now)
            .unwrap();
    assert_eq!(status(&answer), "pending_review");
    f.r.release_sql(&pending.result, &f.clock, f.now).unwrap();
    let running = f.admit(&session, &grant).unwrap();
    f.r.end_sql_grant(&grant, "revoked", "SQL query grant revoked")
        .unwrap();
    assert!(*running.cancel.borrow());
    let fetched =
        f.r.fetch_sql(&session, &pending.result, &f.clock, f.now)
            .unwrap();
    assert_eq!(status(&fetched), "withdrawn");
    assert!(!fetched.contains("9007199254740993"));
    assert!(
        f.r.finish_sql(&session, &running, Ok(rows()), &f.clock, f.now)
            .is_err()
    );
    assert!(f.admit(&session, &grant).is_err());
    let activity = f.r.store.activity().unwrap().join("\n");
    assert!(activity.contains("SQL request denied"));
    assert!(activity.contains("SQL query grant revoked"));
    assert!(activity.contains("SQL result withdrawn"));
    assert!(!activity.contains("SELECT"));
}

#[test]
fn reviewed_results_are_released_once_and_confirmed_after_stdout() {
    let mut f = Fixture::new();
    let (client, session) = f.client(1);
    let (_, other_session) = f.client(2);
    let review = f.review(
        &client,
        &session,
        Uuid::new_v4(),
        ProfileEnvironment::Staging,
        reader(),
    );
    let grant = f.grant(&client, &review, false).unwrap();
    let a = f.admit(&session, &grant).unwrap();
    assert!(a.digest.starts_with("sha256:"));
    let answer =
        f.r.finish_sql(&session, &a, Ok(rows()), &f.clock, f.now)
            .unwrap();
    assert_eq!(status(&answer), "pending_review");
    assert!(
        !answer.contains("9007199254740993"),
        "no data before review"
    );
    assert_eq!(
        status(&f.r.fetch_sql(&session, &a.result, &f.clock, f.now).unwrap()),
        "pending_review"
    );
    // A different session cannot read this result.
    assert!(
        f.r.fetch_sql(&other_session, &a.result, &f.clock, f.now)
            .is_err()
    );
    f.r.release_sql(&a.result, &f.clock, f.now).unwrap();
    let payload = f.r.fetch_sql(&session, &a.result, &f.clock, f.now).unwrap();
    let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(v["status"], "released");
    assert_eq!(
        v["rows"][0][0],
        serde_json::json!({"kind":"int64","value":"9007199254740993"})
    );
    assert_eq!(v["role"], "ds_reader");
    assert_eq!(v["statement"], a.digest.as_str());
    assert_eq!(v["limits"]["maxRows"], 200);
    // Dispatched once; later fetches carry no data.
    let again = f.r.fetch_sql(&session, &a.result, &f.clock, f.now).unwrap();
    assert_eq!(status(&again), "delivered");
    assert!(!again.contains("9007199254740993"));
    f.r.sql_flushed(&session, &a.result).unwrap();
    assert!(f.r.sql_flushed(&session, &a.result).is_err());
    let e =
        f.r.sql
            .results
            .iter()
            .find(|e| e.view.id == a.result)
            .unwrap();
    assert_eq!(e.view.status, "delivered");
    assert!(e.view.payload_json.is_empty() && e.view.result.is_none());

    // Declined results never reach the client.
    let b = f.admit(&session, &grant).unwrap();
    f.r.finish_sql(&session, &b, Ok(rows()), &f.clock, f.now)
        .unwrap();
    f.r.decline_sql(&b.result).unwrap();
    let declined = f.r.fetch_sql(&session, &b.result, &f.clock, f.now).unwrap();
    assert_eq!(status(&declined), "declined");
    assert!(f.r.release_sql(&b.result, &f.clock, f.now).is_err());

    // Native refusals are held like results: the client gets one generic code
    // until the operator releases the native codes. The message stays here.
    let c = f.admit(&session, &grant).unwrap();
    let held =
        f.r.finish_sql(&session, &c, Err(refused()), &f.clock, f.now)
            .unwrap();
    let v: serde_json::Value = serde_json::from_str(&held).unwrap();
    assert_eq!(v["status"], "failed");
    assert_eq!(v["error"]["code"], "held_for_review");
    assert_eq!(v["error"]["sqlstate"], serde_json::Value::Null);
    assert!(!held.contains("25006"));
    assert_eq!(
        status(&f.r.fetch_sql(&session, &c.result, &f.clock, f.now).unwrap()),
        "pending_review"
    );
    f.r.release_sql(&c.result, &f.clock, f.now).unwrap();
    let failed = f.r.fetch_sql(&session, &c.result, &f.clock, f.now).unwrap();
    let v: serde_json::Value = serde_json::from_str(&failed).unwrap();
    assert_eq!(v["status"], "failed");
    assert_eq!(v["error"]["code"], "native_refusal");
    assert_eq!(v["error"]["sqlstate"], "25006");
    assert!(!failed.contains("read-only transaction"));
    // A repeated fetch returns the same codes.
    assert_eq!(
        f.r.fetch_sql(&session, &c.result, &f.clock, f.now).unwrap(),
        failed
    );

    // At most four undecided results per grant.
    for _ in 0..4 {
        let p = f.admit(&session, &grant).unwrap();
        f.r.finish_sql(&session, &p, Ok(rows()), &f.clock, f.now)
            .unwrap();
    }
    assert!(f.admit(&session, &grant).err().unwrap().contains("pending"));
}

#[test]
fn automatic_release_dispatches_within_caps_and_closing_leaves_delivery_uncertain() {
    let mut f = Fixture::new();
    let (client, session) = f.client(1);
    let review = f.review(
        &client,
        &session,
        Uuid::new_v4(),
        ProfileEnvironment::Development,
        reader(),
    );
    let grant = f.grant(&client, &review, true).unwrap();
    let discovered = f.r.discover_sql(&session, &f.clock, f.now).unwrap();
    assert!(discovered.contains(&grant) && discovered.contains("\"automaticRelease\":true"));
    let a = f.admit(&session, &grant).unwrap();
    let payload =
        f.r.finish_sql(&session, &a, Ok(rows()), &f.clock, f.now)
            .unwrap();
    assert_eq!(status(&payload), "released");
    assert!(payload.contains("9007199254740993"));
    // The session closes before the STDIO receipt arrives.
    f.r.close(&session).unwrap();
    assert_eq!(f.r.sql.grants[&grant].view.status, "ended");
    let e =
        f.r.sql
            .results
            .iter()
            .find(|e| e.view.id == a.result)
            .unwrap();
    assert_eq!(e.view.status, "uncertain");
    assert!(e.view.payload_json.is_empty());
    let activity = f.r.store.activity().unwrap().join("\n");
    assert!(activity.contains("SQL result delivery unconfirmed"));
    let _ = RestrictedReadErrorKind::Refused;
}

#[test]
fn pruning_keeps_the_grant_of_every_listed_result() {
    let mut f = Fixture::new();
    let (client, session) = f.client(9);
    let owner = Uuid::new_v4();
    for _ in 0..(MAX_RESULTS + 8) {
        let review = f.review(
            &client,
            &session,
            owner,
            ProfileEnvironment::Staging,
            reader(),
        );
        let grant = f.grant(&client, &review, false).unwrap();
        let admitted = f.admit(&session, &grant).unwrap();
        let refused = RestrictedReadError::native(Some("25006".into()), None, "read-only");
        f.r.finish_sql(&session, &admitted, Err(refused), &f.clock, f.now)
            .unwrap();
        f.r.end_sql_grant(&grant, "revoked", "SQL query grant revoked")
            .unwrap();
    }
    f.r.prune_sql(&f.clock, f.now).unwrap();
    assert_eq!(f.r.sql.results.len(), MAX_RESULTS);
    for e in &f.r.sql.results {
        assert!(f.r.sql.grants.contains_key(&e.view.grant_id));
    }
    let (grants, results) = f.r.sql_views(&f.clock, f.now);
    assert!(
        results
            .iter()
            .all(|r| grants.iter().any(|g| g.id == r.grant_id))
    );
}

#[test]
fn review_warns_when_submitted_sql_can_signal_other_sessions() {
    let quiet = super::commands::review_warnings(&reader(), false, false);
    assert!(quiet.is_empty(), "{quiet:?}");
    let mut identity = reader();
    identity.signals_sessions = true;
    let warnings = super::commands::review_warnings(&identity, false, false);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("other sessions of ds_reader"));
    assert!(warnings[0].contains("dedicated low-privilege login"));
}

#[test]
fn review_refuses_a_login_that_reads_other_sessions_statements() {
    let identity = RestrictedIdentity {
        reads_other_sessions: true,
        ..reader()
    };
    let warnings = super::commands::review_warnings(&identity, false, false);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("ds_reader can read other accounts' statements"));
    assert!(warnings[0].contains("SQL query grants are refused"));
}

#[test]
fn a_result_over_the_delivery_limit_fails_stably() {
    let mut f = Fixture::new();
    let (client, session) = f.client(10);
    let review = f.review(
        &client,
        &session,
        Uuid::new_v4(),
        ProfileEnvironment::Staging,
        reader(),
    );
    let grant = f.grant(&client, &review, false).unwrap();
    let a = f.admit(&session, &grant).unwrap();
    let wide = RestrictedOutput::Rows(RestrictedReadResult {
        columns: vec![Column {
            name: "note".into(),
            native_type: "text".into(),
        }],
        rows: vec![vec![Value::Text("x".repeat(600 * 1024))]],
        row_count: 1,
        truncated: None,
        encoded_bytes: 600 * 1024,
        elapsed_ms: 1,
    });
    let held =
        f.r.finish_sql(&session, &a, Ok(wide), &f.clock, f.now)
            .unwrap();
    let code =
        |p: &str| serde_json::from_str::<serde_json::Value>(p).unwrap()["error"]["code"].clone();
    assert_eq!(code(&held), "held_for_review");
    f.r.release_sql(&a.result, &f.clock, f.now).unwrap();
    let first = f.r.fetch_sql(&session, &a.result, &f.clock, f.now).unwrap();
    assert_eq!(code(&first), "result_too_large");
    // The bridge refuses an empty frame; a repeated fetch must return the same payload.
    let again = f.r.fetch_sql(&session, &a.result, &f.clock, f.now).unwrap();
    assert_eq!(again, first);
}

#[test]
fn held_failures_count_as_pending_and_exhaust_a_suspendable_budget() {
    let mut f = Fixture::new();
    let (client, session) = f.client(11);
    let review = f.review(
        &client,
        &session,
        Uuid::new_v4(),
        ProfileEnvironment::Staging,
        reader(),
    );
    let grant = f.grant(&client, &review, false).unwrap();
    let fail = |f: &mut Fixture| {
        let a = f.admit(&session, &grant).unwrap();
        f.r.finish_sql(&session, &a, Err(refused()), &f.clock, f.now)
            .unwrap();
        a.result
    };

    // Held failures take pending slots, so a client cannot probe faster than review.
    let held: Vec<_> = (0..MAX_PENDING).map(|_| fail(&mut f)).collect();
    assert!(f.admit(&session, &grant).err().unwrap().contains("pending"));
    // A declined failure never reveals its codes.
    f.r.decline_sql(&held[0]).unwrap();
    let declined = f.r.fetch_sql(&session, &held[0], &f.clock, f.now).unwrap();
    assert_eq!(status(&declined), "declined");
    assert!(!declined.contains("25006"));
    for id in &held[1..] {
        f.r.release_sql(id, &f.clock, f.now).unwrap();
    }

    // The budget suspends the grant; its results stay with the operator.
    let mut last = String::new();
    for _ in MAX_PENDING as u32..FAILURE_BUDGET {
        last = fail(&mut f);
    }
    assert_eq!(f.r.sql.grants[&grant].view.status, "suspended");
    assert_eq!(f.r.sql.grants[&grant].view.failures, FAILURE_BUDGET);
    let refused_call = f.admit(&session, &grant).err().unwrap();
    assert!(refused_call.contains("suspended"), "{refused_call}");
    assert_eq!(
        status(&f.r.fetch_sql(&session, &last, &f.clock, f.now).unwrap()),
        "pending_review"
    );
    // A suspended grant is not offered to the client.
    assert!(
        !f.r.discover_sql(&session, &f.clock, f.now)
            .unwrap()
            .contains(&grant)
    );
    let (grants, _) = f.r.sql_views(&f.clock, f.now);
    assert_eq!(grants[0].status, "suspended");
    let activity = f.r.store.activity().unwrap().join("\n");
    assert!(activity.contains("SQL failure held for operator review"));
    assert!(activity.contains("suspended after repeated failures"));

    // Only a suspended, unexpired grant can be resumed; resuming resets the budget.
    let other = f.review(
        &client,
        &session,
        Uuid::new_v4(),
        ProfileEnvironment::Staging,
        reader(),
    );
    let active = f.grant(&client, &other, false).unwrap();
    assert!(f.r.resume_sql(&active, &f.clock, f.now).is_err());
    assert!(f.r.resume_sql(&grant, &f.clock, f.later(16)).is_err());
    f.r.resume_sql(&grant, &f.clock, f.now).unwrap();
    assert_eq!(f.r.sql.grants[&grant].view.status, "active");
    assert_eq!(f.r.sql.grants[&grant].view.failures, 0);
    f.r.release_sql(&last, &f.clock, f.now).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &f.r.fetch_sql(&session, &last, &f.clock, f.now).unwrap()
        )
        .unwrap()["error"]["sqlstate"],
        "25006"
    );
    assert!(f.admit(&session, &grant).is_ok());

    // Revocation ends a suspended grant like an active one.
    f.r.end_sql_grant(&grant, "revoked", "SQL query grant revoked")
        .unwrap();
    assert_eq!(f.r.sql.grants[&grant].view.status, "revoked");
}

#[test]
fn automatic_release_returns_failure_codes_directly() {
    let mut f = Fixture::new();
    let (client, session) = f.client(12);
    let review = f.review(
        &client,
        &session,
        Uuid::new_v4(),
        ProfileEnvironment::Development,
        reader(),
    );
    let grant = f.grant(&client, &review, true).unwrap();
    let a = f.admit(&session, &grant).unwrap();
    let failed =
        f.r.finish_sql(&session, &a, Err(refused()), &f.clock, f.now)
            .unwrap();
    let v: serde_json::Value = serde_json::from_str(&failed).unwrap();
    assert_eq!(v["error"]["sqlstate"], "25006");
    assert_eq!(f.r.sql.grants[&grant].view.failures, 0);
}

#[test]
fn failures_before_the_statement_are_held_but_do_not_spend_the_budget() {
    use datastratum_core::RestrictedReadErrorKind as Kind;
    let mut f = Fixture::new();
    let (client, session) = f.client(13);
    let review = f.review(
        &client,
        &session,
        Uuid::new_v4(),
        ProfileEnvironment::Staging,
        reader(),
    );
    let grant = f.grant(&client, &review, false).unwrap();
    // Opening the dedicated connection, beginning the read-only transaction and
    // the eligibility check happen before the statement reaches the server.
    let infrastructure = [
        RestrictedReadError::new(Kind::Unavailable, "The read connection closed.").infrastructure(),
        RestrictedReadError::new(Kind::Cancelled, "The restricted read was cancelled."),
        RestrictedReadError::new(Kind::Ineligible, "The login can now assume a superuser.")
            .infrastructure(),
        RestrictedReadError::new(Kind::SessionChanged, "The profile changed.").infrastructure(),
        RestrictedReadError::native(Some("53300".into()), None, "too many connections")
            .infrastructure(),
        RestrictedReadError::native(Some("08006".into()), None, "connection failure")
            .infrastructure(),
        RestrictedReadError::native(Some("08004".into()), Some(1040), "Too many connections")
            .infrastructure(),
        RestrictedReadError::native(Some("42000".into()), Some(1203), "max_user_connections")
            .infrastructure(),
    ];
    for (n, error) in infrastructure
        .into_iter()
        .cycle()
        .take(2 * FAILURE_BUDGET as usize)
        .enumerate()
    {
        let a = f.admit(&session, &grant).unwrap();
        let held =
            f.r.finish_sql(&session, &a, Err(error), &f.clock, f.now)
                .unwrap();
        // Held like any failure, so its codes still wait for the operator.
        assert!(held.contains("held_for_review"), "{n}: {held}");
        f.r.decline_sql(&a.result).unwrap();
    }
    assert_eq!(f.r.sql.grants[&grant].view.status, "active");
    assert_eq!(f.r.sql.grants[&grant].view.failures, 0);

    // From prepare onwards every failure counts, whatever its kind or code,
    // because the statement can choose which error it raises. A row over the
    // packet limit, a lost connection or a server shutdown during the
    // statement are no exception.
    for error in [
        refused(),
        RestrictedReadError::new(Kind::Unavailable, "The read connection closed."),
        RestrictedReadError::new(Kind::TooLarge, "A row exceeds the packet limit."),
        RestrictedReadError::native(Some("57P01".into()), None, "terminating connection"),
        RestrictedReadError::native(Some("25P03".into()), None, "idle in transaction"),
        RestrictedReadError::native(Some("08S01".into()), Some(1927), "Connection was killed"),
        RestrictedReadError::new(Kind::SessionChanged, "COMMIT"),
        RestrictedReadError::new(
            Kind::Timeout,
            "The restricted read exceeded its time limit.",
        ),
    ] {
        let a = f.admit(&session, &grant).unwrap();
        f.r.finish_sql(&session, &a, Err(error), &f.clock, f.now)
            .unwrap();
        f.r.decline_sql(&a.result).unwrap();
    }
    assert_eq!(f.r.sql.grants[&grant].view.failures, FAILURE_BUDGET);
    assert_eq!(f.r.sql.grants[&grant].view.status, "suspended");
    for error in [
        RestrictedReadError::native(Some("57014".into()), None, "statement timeout"),
        RestrictedReadError::native(Some("55P03".into()), None, "lock timeout"),
        RestrictedReadError::native(Some("53300".into()), None, "too many connections"),
        RestrictedReadError::native(Some("HY000".into()), Some(1205), "lock wait timeout"),
        RestrictedReadError::new(Kind::Ineligible, "raised by the statement"),
        RestrictedReadError::new(Kind::Unsupported, "screened"),
        RestrictedReadError::new(Kind::MultipleStatements, "two statements"),
    ] {
        assert!(super::client_caused(&error), "{error:?}");
    }
}
