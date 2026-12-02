//! Run the sibling administration_fixture.py for real TLS connections and native ACLs.
use datastratum_core::{AdminData, AdminErrorKind, AdminScopeKind};
use datastratum_postgres::{Config, PageLimits, Session, TransactionStatus, administration::*};
use std::{env, fs, path::PathBuf, time::Duration};

struct Fixture {
    port: u16,
    password: Vec<u8>,
    ca: Vec<u8>,
}

impl Fixture {
    async fn connect(&self, database: &str, login: &str) -> Session {
        let mut config = Config::new();
        config
            .host("localhost")
            .hostaddr("127.0.0.1".parse().unwrap())
            .port(self.port)
            .user(login)
            .dbname(database)
            .password(&self.password);
        Session::connect(config, Some(&self.ca)).await.unwrap()
    }
}

async fn statement(s: &mut Session, sql: &str) {
    s.operation()
        .unwrap()
        .run(sql, &[], PageLimits::default(), |_| {
            std::future::ready(Ok(()))
        })
        .await
        .unwrap();
}

fn precise_utc(time: &str) {
    assert_eq!(time.len(), 27);
    assert_eq!(&time[19..20], ".");
    assert!(time.as_bytes()[20..26].iter().all(u8::is_ascii_digit));
    assert!(time.ends_with('Z'));
}

fn privilege(
    data: &AdminData,
    scope_kind: AdminScopeKind,
    name: &str,
    grant: &str,
) -> (bool, bool) {
    let scope = data
        .scopes
        .iter()
        .find(|s| s.kind == scope_kind && s.name == name)
        .unwrap();
    let capability = scope.privileges.iter().find(|p| p.name == grant).unwrap();
    (capability.granted, capability.column_grant)
}

#[tokio::test]
#[ignore = "Run crates/postgres/tests/administration_fixture.py on its own disposable TLS server."]
async fn role_visibility_privileges_limits_and_session_ownership() {
    let root = PathBuf::from(env::var_os("DS_ADMIN_NATIVE_ROOT").unwrap());
    let fixture = Fixture {
        port: env::var("DS_ADMIN_NATIVE_PORT").unwrap().parse().unwrap(),
        password: fs::read(root.join("secret")).unwrap(),
        ca: fs::read(root.join("ca.crt")).unwrap(),
    };
    let db = "fixture_db";
    let mut explorer = fixture.connect(db, "ds_reader").await;
    let mut reader = fixture.connect(db, "ds_reader").await;
    let mut monitor = fixture.connect(db, "ds_monitor").await;
    let mut separate = fixture.connect("separate_db", "ds_worker").await;
    let _inherited = fixture.connect(db, "ds_inherited").await;
    let mut worker = fixture.connect(db, "ds_worker").await;
    let (started, pending) = tokio::sync::oneshot::channel();
    let worker_job = tokio::spawn(async move {
        let operation = worker.operation().unwrap();
        started.send(operation.cancellation()).ok().unwrap();
        let _ = operation
            .run("SELECT pg_sleep(180)", &[], PageLimits::default(), |_| {
                std::future::ready(Ok(()))
            })
            .await;
    });
    let cancel_worker = pending.await.unwrap();
    let owner = identity(&mut explorer).await.unwrap();
    let monitor_owner = identity(&mut monitor).await.unwrap();
    assert_eq!(owner.database, db);
    assert_eq!(owner.login, "ds_reader");
    assert_eq!(owner.role_oid, owner.login_oid);
    precise_utc(&owner.server_start);
    let data = observe(&mut reader, &owner).await.unwrap();
    assert_eq!(reader.transaction_status(), TransactionStatus::Idle);
    assert!(
        data.sessions_error.is_none() && data.scopes_error.is_none(),
        "{:?} {:?}",
        data.sessions_error,
        data.scopes_error
    );
    assert!(!data.sessions_limited && !data.scopes_limited);
    assert_eq!(data.server.encoding, "UTF8");
    assert_eq!(data.server.time_zone, "America/Cancun");
    assert_eq!(data.server.version_number, "160016");
    assert!(data.server.read_only && !data.server.in_recovery);
    assert_eq!(data.server.started_at, owner.server_start);
    precise_utc(&data.observed_at);

    let me = &data.sessions[0];
    assert!(me.is_self && me.readable);
    assert_eq!(me.pid, data.backend_pid);
    assert_eq!(me.state.as_deref(), Some("active"));
    precise_utc(me.started_at.as_deref().unwrap());
    let peer = data
        .sessions
        .iter()
        .find(|s| !s.is_self && s.login == owner.login)
        .unwrap();
    assert!(peer.readable && peer.started_at.is_some());
    let inherited = data
        .sessions
        .iter()
        .find(|s| s.login == "ds_inherited")
        .unwrap();
    assert!(inherited.readable && inherited.started_at.is_some());
    let worker_rows: Vec<_> = data
        .sessions
        .iter()
        .filter(|s| s.login == "ds_worker")
        .collect();
    assert_eq!(worker_rows.len(), 1);
    let hidden = worker_rows[0];
    assert!(!hidden.readable);
    assert!(
        hidden.state.is_none()
            && hidden.wait_type.is_none()
            && hidden.wait_event.is_none()
            && hidden.started_at.is_none()
    );

    use AdminScopeKind::{Database, Schema, Table};
    assert_eq!(privilege(&data, Database, db, "CONNECT"), (true, false));
    assert_eq!(privilege(&data, Database, db, "TEMPORARY"), (false, false));
    assert_eq!(privilege(&data, Schema, "dispatch", "USAGE"), (true, false));
    assert_eq!(
        privilege(&data, Schema, "dispatch", "CREATE"),
        (false, false)
    );
    assert_eq!(privilege(&data, Table, "orders", "SELECT"), (true, false));
    assert_eq!(privilege(&data, Table, "orders", "UPDATE"), (false, true));
    assert_eq!(privilege(&data, Table, "orders", "INSERT"), (false, false));
    assert_eq!(
        privilege(&data, Table, "Order.\"Archive", "SELECT"),
        (true, false)
    );
    assert!(
        data.scopes
            .iter()
            .all(|s| s.oid > 0 && (s.kind != Table || s.schema.as_deref() == Some("dispatch")))
    );
    assert!(
        data.scopes
            .iter()
            .all(|s| s.name != "closed_book" && s.name != "z_bulk")
    );
    let monitoring = observe(&mut monitor, &monitor_owner).await.unwrap();
    assert!(monitoring.scopes_error.is_none() && monitoring.sessions_error.is_none());
    let worker = monitoring
        .sessions
        .iter()
        .find(|s| s.pid == hidden.pid)
        .unwrap();
    assert!(worker.readable && worker.started_at.is_some());
    assert_eq!(worker.state.as_deref(), Some("active"));
    assert_eq!(worker.wait_type.as_deref(), Some("Timeout"));
    assert_eq!(worker.wait_event.as_deref(), Some("PgSleep"));
    assert!(monitoring.scopes_limited && monitoring.scopes.len() < SCOPE_LIMIT);
    assert!(serde_json::to_vec(&monitoring.scopes).unwrap().len() <= SCOPE_BYTES);

    let mut denied = fixture.connect(db, "ds_denied").await;
    let denied_id = identity(&mut denied).await.unwrap();
    let denied_sessions = observe(&mut denied, &denied_id).await.unwrap();
    assert_eq!(
        denied_sessions.sessions_error.as_ref().unwrap().kind,
        AdminErrorKind::Denied
    );
    assert_eq!(
        denied_sessions.sessions_error.unwrap().sqlstate.as_deref(),
        Some("42501")
    );
    assert!(denied_sessions.sessions.is_empty() && !denied_sessions.sessions_limited);
    assert!(denied_sessions.scopes_error.is_none() && !denied_sessions.scopes.is_empty());
    let mut no_priv = fixture.connect(db, "ds_scope_denied").await;
    let no_priv_id = identity(&mut no_priv).await.unwrap();
    let denied_grants = observe(&mut no_priv, &no_priv_id).await.unwrap();
    assert_eq!(
        denied_grants.scopes_error.as_ref().unwrap().kind,
        AdminErrorKind::Denied
    );
    assert_eq!(
        denied_grants.scopes_error.unwrap().sqlstate.as_deref(),
        Some("42501")
    );
    assert!(denied_grants.scopes.is_empty() && !denied_grants.scopes_limited);
    assert!(denied_grants.sessions_error.is_none() && !denied_grants.sessions.is_empty());

    for mismatch in [
        Identity {
            database_oid: owner.database_oid + 1,
            ..owner.clone()
        },
        Identity {
            server_start: "stale".into(),
            ..owner.clone()
        },
        monitor_owner.clone(),
    ] {
        assert_eq!(
            observe(&mut reader, &mismatch).await.unwrap_err().kind,
            AdminErrorKind::Stale
        );
    }
    let other_db = identity(&mut separate).await.unwrap();
    assert_eq!(other_db.database, "separate_db");
    assert_eq!(
        observe(&mut separate, &owner).await.unwrap_err().kind,
        AdminErrorKind::Stale
    );
    statement(&mut reader, "SET ROLE ds_dispatch").await;
    let switched = identity(&mut reader).await.unwrap();
    assert_eq!(
        (switched.role.as_str(), switched.login.as_str()),
        ("ds_dispatch", "ds_reader")
    );
    assert_ne!(switched.role_oid, switched.login_oid);
    assert_eq!(
        observe(&mut reader, &owner).await.unwrap_err().kind,
        AdminErrorKind::Stale
    );
    statement(&mut reader, "RESET ROLE").await;
    statement(&mut reader, "BEGIN").await;
    assert_eq!(
        observe(&mut reader, &owner).await.unwrap_err().kind,
        AdminErrorKind::Busy
    );
    assert_eq!(reader.transaction_status(), TransactionStatus::Active);
    statement(&mut reader, "ROLLBACK").await;
    cancel_worker.request().await.unwrap();
    worker_job.await.unwrap();
    let mut fresh = observe(&mut reader, &owner).await.unwrap();
    for _ in 0..30 {
        if !fresh.sessions.iter().any(|s| s.pid == hidden.pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        fresh = observe(&mut reader, &owner).await.unwrap();
    }
    assert!(fresh.sessions.iter().all(|s| s.pid != hidden.pid));

    let mut roster = Vec::new();
    for _ in 0..SESSION_LIMIT {
        roster.push(fixture.connect(db, "ds_reader").await);
    }
    let mut latest = fixture.connect(db, "ds_reader").await;
    let budget = observe(&mut latest, &owner).await.unwrap();
    assert!(budget.sessions_limited);
    assert_eq!(budget.sessions.len(), SESSION_LIMIT);
    assert!(budget.sessions[0].is_self && budget.sessions[0].pid == budget.backend_pid);
    assert!(serde_json::to_vec(&budget.sessions).unwrap().len() <= SESSION_BYTES);
}
