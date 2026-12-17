//! Native refusals of the restricted read service against the development fixture.
//!
//! Start and seed it with `python3 scripts/fixtures/manage.py up --profile core`
//! and `python3 scripts/fixtures/manage.py seed --size small`, then run
//! `cargo test -p datastratum-postgres --features fixtures --test restricted_read -- --ignored`.
use datastratum_core::{
    RestrictedReadCaps, RestrictedReadError, RestrictedReadErrorKind, RestrictedTruncation, Value,
};
use datastratum_postgres::{Config, Session, administration, restricted_read};
use std::{
    fs,
    future::pending,
    path::PathBuf,
    time::{Duration, Instant},
};

fn local(name: &str) -> String {
    let path = std::env::var_os("DS_RR_PG_FIXTURE_ROOT").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/.local"),
        PathBuf::from,
    );
    if name == "port" {
        let env = fs::read_to_string(path.join("compose.env")).expect("initialized fixture");
        return env
            .lines()
            .find_map(|l| l.strip_prefix("DS_DEV_PORT="))
            .unwrap()
            .to_owned();
    }
    fs::read_to_string(path.join(name))
        .unwrap()
        .trim_end()
        .to_owned()
}

async fn login(user: &str, password: &str) -> Session {
    login_with_options(user, password, None).await
}

async fn login_with_options(user: &str, password: &str, options: Option<&str>) -> Session {
    let mut config = Config::new();
    config
        .host("127.0.0.1")
        .port(local("port").parse().unwrap())
        .dbname("datastratum_fixture")
        .user(user)
        .password(password)
        .connect_timeout(Duration::from_secs(5));
    if let Some(options) = options {
        config.options(options);
    }
    Session::connect_loopback_fixture(config).await.unwrap()
}
async fn owner() -> tokio_postgres::Client {
    let (client, connection) = tokio_postgres::connect(
        &format!(
            "host=127.0.0.1 port={} dbname=datastratum_fixture user=ds_fixture password={}",
            local("port"),
            local("dev-owner")
        ),
        tokio_postgres::NoTls,
    )
    .await
    .unwrap();
    tokio::spawn(connection);
    client
}
async fn reader() -> Session {
    login("ds_reader", &local("dev-reader")).await
}
async fn writer() -> Session {
    login("ds_writer", &local("dev-writer")).await
}
fn caps(rows: u32, bytes: u32, seconds: u32) -> RestrictedReadCaps {
    RestrictedReadCaps {
        max_rows: rows,
        max_bytes: bytes,
        timeout_seconds: seconds,
    }
}
async fn run(
    session: Session,
    sql: &str,
) -> Result<datastratum_core::RestrictedReadResult, RestrictedReadError> {
    restricted_read::execute(session, sql, RestrictedReadCaps::default(), pending()).await
}
/// The server ends a cancelled statement or a closed session asynchronously.
/// Wait a few seconds at most for `count` to reach zero.
async fn none_within_seconds(admin: &tokio_postgres::Client, count: &str, failure: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left: i64 = admin.query_one(count, &[]).await.unwrap().get(0);
        if left == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "{failure}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
fn refused(result: Result<impl std::fmt::Debug, RestrictedReadError>, sqlstate: &str, case: &str) {
    let e = result.expect_err(case);
    assert_eq!(e.kind, RestrictedReadErrorKind::Refused, "{case}: {e:?}");
    assert_eq!(e.sqlstate.as_deref(), Some(sqlstate), "{case}: {e:?}");
    println!("{case}: refused natively [SQLSTATE {sqlstate}]");
}

#[tokio::test]
#[ignore = "requires the development PostgreSQL fixture"]
async fn restricted_reads_check_the_reviewed_native_origin_in_the_transaction() {
    let mut original = reader().await;
    let identity = administration::identity(&mut original).await.unwrap();

    let mut matching = reader().await;
    restricted_read::bind_origin(&mut matching, identity.clone());
    assert_eq!(
        restricted_read::inspect(&mut matching).await.unwrap().login,
        identity.login
    );
    assert_eq!(run(matching, "SELECT 1").await.unwrap().row_count, 1);

    let mut wrong_login = writer().await;
    restricted_read::bind_origin(&mut wrong_login, identity.clone());
    let error = restricted_read::inspect(&mut wrong_login)
        .await
        .unwrap_err();
    assert_eq!(error.kind, RestrictedReadErrorKind::SessionChanged);
    assert!(error.infrastructure);

    // Same database and login names on a replacement instance are insufficient.
    let mut wrong_instance = identity;
    wrong_instance.server_start = "2000-01-01T00:00:00.000000Z".into();
    let mut routed = reader().await;
    restricted_read::bind_origin(&mut routed, wrong_instance.clone());
    let error = run(routed, "SELECT 1").await.unwrap_err();
    assert_eq!(error.kind, RestrictedReadErrorKind::SessionChanged);
    assert!(error.infrastructure);

    let mut routed = reader().await;
    restricted_read::bind_origin(&mut routed, wrong_instance);
    let error =
        restricted_read::explain(routed, "SELECT 1", RestrictedReadCaps::default(), pending())
            .await
            .unwrap_err();
    assert_eq!(error.kind, RestrictedReadErrorKind::SessionChanged);
    assert!(error.infrastructure);
}

#[tokio::test]
#[ignore = "requires the development PostgreSQL fixture"]
async fn restricted_reads_are_enforced_natively() {
    let admin = owner().await;
    let schema = format!("rr_{}", uuid::Uuid::new_v4().simple());
    admin
        .batch_execute(&format!(
            "CREATE SCHEMA {schema};
             GRANT USAGE ON SCHEMA {schema} TO ds_reader, ds_writer;
             CREATE TABLE {schema}.probe(id bigint PRIMARY KEY, note text);
             INSERT INTO {schema}.probe VALUES (9007199254740993, 'shared'), (2, NULL);
             CREATE TABLE {schema}.private(id int, secret text);
             INSERT INTO {schema}.private VALUES (1, 'hidden');
             CREATE SEQUENCE {schema}.counter;
             GRANT SELECT ON {schema}.probe TO ds_reader;
             GRANT SELECT, INSERT, UPDATE, DELETE ON {schema}.probe TO ds_writer;
             GRANT USAGE, SELECT, UPDATE ON SEQUENCE {schema}.counter TO ds_reader, ds_writer;
             GRANT CREATE ON SCHEMA {schema} TO ds_writer;
             CREATE FUNCTION {schema}.stamp() RETURNS bigint LANGUAGE sql SECURITY DEFINER
               AS 'INSERT INTO {schema}.probe VALUES (99, ''written'') RETURNING id';
             GRANT EXECUTE ON FUNCTION {schema}.stamp() TO ds_reader, ds_writer;"
        ))
        .await
        .unwrap();
    let version: String = admin
        .query_one("SHOW server_version", &[])
        .await
        .unwrap()
        .get(0);
    println!("PostgreSQL {version}");

    // Typed, lossless values from the least-privilege login.
    let ok = run(
        reader().await,
        &format!("SELECT id, note FROM {schema}.probe ORDER BY id DESC"),
    )
    .await
    .unwrap();
    assert_eq!(ok.columns[0].native_type, "int8");
    assert_eq!(ok.rows[0][0], Value::Int64("9007199254740993".into()));
    assert_eq!(ok.rows[1][1], Value::Null);
    assert_eq!(ok.truncated, None);

    // The role facts the desktop shows before granting.
    let mut s = reader().await;
    let id = restricted_read::inspect(&mut s).await.unwrap();
    assert_eq!(
        (id.login.as_str(), id.role.as_str()),
        ("ds_reader", "ds_reader")
    );
    assert!(!id.superuser && !id.can_write, "{id:?}");
    let mut s = writer().await;
    let id = restricted_read::inspect(&mut s).await.unwrap();
    assert!(id.can_write && !id.superuser, "{id:?}");
    println!("ds_writer write privileges: {:?}", id.write_privileges);

    // The writer holds INSERT/UPDATE/CREATE, so these refusals come from the
    // read-only transaction rather than from missing privileges.
    for (case, sql) in [
        (
            "INSERT",
            format!("INSERT INTO {schema}.probe VALUES (5, 'x')"),
        ),
        ("UPDATE", format!("UPDATE {schema}.probe SET note = 'x'")),
        ("DELETE", format!("DELETE FROM {schema}.probe")),
        (
            "CREATE TABLE",
            format!("CREATE TABLE {schema}.made(id int)"),
        ),
        ("CREATE TEMP TABLE", "CREATE TEMP TABLE made(id int)".into()),
        ("DROP TABLE", format!("DROP TABLE {schema}.probe")),
        (
            "SELECT FOR UPDATE",
            format!("SELECT id FROM {schema}.probe FOR UPDATE"),
        ),
        (
            "SELECT FOR SHARE",
            format!("SELECT id FROM {schema}.probe FOR SHARE"),
        ),
        (
            "data-modifying CTE",
            format!("WITH w AS (DELETE FROM {schema}.probe RETURNING id) SELECT count(*) FROM w"),
        ),
        (
            "nextval side effect",
            format!("SELECT nextval('{schema}.counter')"),
        ),
        (
            "setval side effect",
            format!("SELECT setval('{schema}.counter', 7)"),
        ),
        ("SECURITY DEFINER write", format!("SELECT {schema}.stamp()")),
        ("lo_create", "SELECT lo_create(0)".into()),
    ] {
        refused(run(writer().await, &sql).await, "25006", case);
    }
    refused(
        run(writer().await, "SET TRANSACTION READ WRITE").await,
        "25001",
        "SET TRANSACTION READ WRITE",
    );
    refused(
        run(
            writer().await,
            "SELECT set_config('transaction_read_only', 'off', true)",
        )
        .await,
        "25001",
        "set_config(transaction_read_only)",
    );
    refused(
        run(
            writer().await,
            &format!("COMMIT; INSERT INTO {schema}.probe VALUES (6, 'x')"),
        )
        .await,
        "42601",
        "COMMIT followed by a second statement",
    );
    refused(
        run(
            writer().await,
            &format!("SELECT 1; DELETE FROM {schema}.probe"),
        )
        .await,
        "42601",
        "two statements",
    );
    for end in ["COMMIT", "ROLLBACK", "COMMIT AND CHAIN", "END"] {
        let e = run(writer().await, end).await.unwrap_err();
        assert_eq!(
            e.kind,
            RestrictedReadErrorKind::SessionChanged,
            "{end}: {e:?}"
        );
        println!("{end}: withheld after the transaction ended");
    }
    let e = run(writer().await, "RESET ROLE").await;
    assert!(
        e.is_ok(),
        "a no-op role reset keeps the same identity: {e:?}"
    );
    // The reader lacks the private table entirely.
    refused(
        run(
            reader().await,
            &format!("SELECT secret FROM {schema}.private"),
        )
        .await,
        "42501",
        "unprivileged SELECT",
    );
    let e = run(
        reader().await,
        &format!("SELECT * FROM {schema}.probe WHERE id = $1"),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Parameters);

    // An advisory session lock cannot outlive the discarded session.
    run(reader().await, "SELECT pg_advisory_lock(424242)")
        .await
        .unwrap();
    none_within_seconds(
        &admin,
        "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND objid = 424242",
        "the restricted session's advisory lock outlived it",
    )
    .await;
    let free: bool = admin
        .query_one("SELECT pg_try_advisory_lock(424242)", &[])
        .await
        .unwrap()
        .get(0);
    assert!(free, "the restricted session's advisory lock outlived it");
    admin
        .batch_execute("SELECT pg_advisory_unlock_all()")
        .await
        .unwrap();

    // Caps.
    let r = restricted_read::execute(
        reader().await,
        "SELECT g FROM generate_series(1, 1000000) g",
        caps(200, 64 * 1024, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(
        (r.row_count, r.truncated),
        (200, Some(RestrictedTruncation::Rows))
    );
    let r = restricted_read::execute(
        reader().await,
        "SELECT repeat('x', 1000) FROM generate_series(1, 50)",
        caps(200, 4096, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(r.truncated, Some(RestrictedTruncation::Bytes));
    assert!(
        r.encoded_bytes <= 4096 && r.row_count == 3,
        "{} {}",
        r.row_count,
        r.encoded_bytes
    );
    let r = restricted_read::execute(
        reader().await,
        "SELECT repeat('x', 5000)",
        caps(200, 4096, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(
        (r.row_count, r.truncated),
        (0, Some(RestrictedTruncation::Bytes))
    );
    // Execution stops near the byte cap. The statement fails at row 40, but the
    // cap is reached at row 4 of the first 16-row batch, so the server never
    // computes row 40 (it used to run to the 201-row limit first).
    let r = restricted_read::execute(
        reader().await,
        "SELECT repeat('x', 1000) || (1 / (40 - g))::text \
         FROM generate_series(1, 250) g",
        caps(200, 4096, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(
        (r.row_count, r.truncated),
        (3, Some(RestrictedTruncation::Bytes))
    );
    // Batches still deliver every row up to the row cap.
    let r = restricted_read::execute(
        reader().await,
        "SELECT g FROM generate_series(1, 33) g",
        caps(200, 4096, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!((r.row_count, r.truncated), (33, None));
    let r = restricted_read::execute(
        reader().await,
        "SELECT g FROM generate_series(1, 32) g",
        caps(32, 4096, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!((r.row_count, r.truncated), (32, None));
    let r = restricted_read::execute(
        reader().await,
        "SELECT g FROM generate_series(1, 33) g",
        caps(32, 4096, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(
        (r.row_count, r.truncated),
        (32, Some(RestrictedTruncation::Rows))
    );
    println!(
        "row cap 200 and byte cap 4096 truncated explicitly; execution stopped near the byte cap"
    );
    let started = Instant::now();
    let e = restricted_read::execute(
        reader().await,
        "SELECT pg_sleep(20)",
        caps(200, 4096, 2),
        pending(),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Timeout, "{e:?}");
    assert!(started.elapsed() < Duration::from_secs(6));
    println!("statement timeout: {e} after {:?}", started.elapsed());
    let started = Instant::now();
    let e = restricted_read::execute(
        reader().await,
        "SELECT set_config('statement_timeout', '0', true), pg_sleep(20)",
        caps(200, 4096, 2),
        pending(),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Timeout, "{e:?}");
    assert!(started.elapsed() < Duration::from_secs(8));
    println!(
        "statement timeout survived set_config: {e} after {:?}",
        started.elapsed()
    );
    // Each 16-row batch takes 0.8 s, under the 1 s cap, and the statement 7.5 s.
    // statement_timeout restarts with every Execute, so the server must be given
    // only what remains of one deadline for the whole statement.
    let started = Instant::now();
    let e = restricted_read::execute(
        reader().await,
        "SELECT g, pg_sleep(0.05) FROM generate_series(1, 150) g",
        caps(200, 64 * 1024, 1),
        pending(),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Timeout, "{e:?}");
    assert_eq!(e.sqlstate.as_deref(), Some("57014"), "{e:?}");
    assert!(
        started.elapsed() < Duration::from_millis(1900),
        "{:?}",
        started.elapsed()
    );
    println!(
        "one deadline across fetch batches: {e} after {:?}",
        started.elapsed()
    );
    let started = Instant::now();
    let e = restricted_read::execute(
        reader().await,
        "SELECT pg_sleep(20)",
        caps(200, 4096, 30),
        tokio::time::sleep(Duration::from_millis(500)),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(4));
    // Far below the 20 s the statement would otherwise run.
    none_within_seconds(
        &admin,
        "SELECT count(*) FROM pg_stat_activity WHERE usename = 'ds_reader' AND query LIKE '%pg_sleep(20)%' AND state = 'active'",
        "a cancelled statement kept running",
    )
    .await;
    println!("caller cancellation stopped the server statement");

    // Estimates never execute the statement.
    let started = Instant::now();
    let plan = restricted_read::explain(
        writer().await,
        &format!("INSERT INTO {schema}.probe SELECT g, 'x' FROM generate_series(100, 200) g"),
        RestrictedReadCaps::default(),
        pending(),
    )
    .await
    .unwrap();
    assert!(
        plan.plan_json.contains("\"Node Type\": \"ModifyTable\"")
            || plan.plan_json.contains("ModifyTable")
    );
    let plan = restricted_read::explain(
        reader().await,
        "SELECT pg_sleep(20)",
        RestrictedReadCaps::default(),
        pending(),
    )
    .await
    .unwrap();
    assert!(!plan.plan_json.contains("Actual"));
    assert!(started.elapsed() < Duration::from_secs(4));
    for smuggled in [
        "ANALYZE SELECT 1",
        "(ANALYZE) SELECT 1",
        "SELECT 1; SELECT 2",
    ] {
        assert!(
            restricted_read::explain(
                reader().await,
                smuggled,
                RestrictedReadCaps::default(),
                pending()
            )
            .await
            .is_err(),
            "{smuggled}"
        );
    }
    println!("explain returned estimates only");

    // Ineligible logins.
    let mut owner_session = login("ds_fixture", &local("dev-owner")).await;
    assert!(
        restricted_read::inspect(&mut owner_session)
            .await
            .unwrap()
            .superuser
    );
    let e = run(owner_session, "SELECT 1").await.unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Ineligible);
    // Refused before the statement reached the server, so no grant budget is spent.
    assert!(e.infrastructure, "{e:?}");
    let hop = format!("rr_hop_{}", &schema[3..15]);
    let password = uuid::Uuid::new_v4().simple().to_string();
    admin
        .batch_execute(&format!(
            "CREATE ROLE {hop} LOGIN PASSWORD '{password}';
             GRANT CONNECT ON DATABASE datastratum_fixture TO {hop};
             GRANT ds_fixture TO {hop} WITH INHERIT FALSE, SET TRUE;"
        ))
        .await
        .unwrap();
    let e = run(
        login(&hop, &password).await,
        "SELECT set_config('role', 'ds_fixture', true), pg_read_file('PG_VERSION')",
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Ineligible, "{e:?}");
    println!("a login that can assume a superuser is ineligible");

    let rows: i64 = admin
        .query_one(&format!("SELECT count(*) FROM {schema}.probe"), &[])
        .await
        .unwrap()
        .get(0);
    let seq: i64 = admin
        .query_one(&format!("SELECT last_value FROM {schema}.counter"), &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        (rows, seq),
        (2, 1),
        "a refused statement changed the fixture"
    );
    admin
        .batch_execute(&format!("DROP SCHEMA {schema} CASCADE; REVOKE CONNECT ON DATABASE datastratum_fixture FROM {hop}; DROP ROLE {hop};"))
        .await
        .unwrap();
    println!("independent check: fixture rows and sequence unchanged");
}

/// Predefined roles that reach server files or programs are superuser-equivalent:
/// a read-only transaction does not stop `COPY … TO PROGRAM`, `COPY … TO` a file
/// or `pg_read_file`, so a login holding them must be ineligible.
#[tokio::test]
#[ignore = "requires the development PostgreSQL fixture"]
async fn server_file_and_program_roles_are_ineligible() {
    let admin = owner().await;
    for role in [
        "pg_execute_server_program",
        "pg_write_server_files",
        "pg_read_server_files",
    ] {
        let name = format!("rr_{}", uuid::Uuid::new_v4().simple());
        let password = uuid::Uuid::new_v4().simple().to_string();
        admin
            .batch_execute(&format!(
                "CREATE ROLE {name} LOGIN PASSWORD '{password}';
                 GRANT {role} TO {name};
                 GRANT CONNECT ON DATABASE datastratum_fixture TO {name};"
            ))
            .await
            .unwrap();
        let mut s = login(&name, &password).await;
        let id = restricted_read::inspect(&mut s).await.unwrap();
        let marker = format!("/tmp/{name}");
        let probe = match role {
            "pg_execute_server_program" => format!("COPY (SELECT 1) TO PROGRAM 'touch {marker}'"),
            "pg_write_server_files" => format!("COPY (SELECT 1) TO '{marker}'"),
            _ => "SELECT pg_read_file('/etc/hostname')".to_owned(),
        };
        let outcome = run(login(&name, &password).await, &probe).await;
        let written: Option<String> = admin
            .query_one(
                "SELECT (pg_stat_file($1::text, true)).modification::text",
                &[&marker],
            )
            .await
            .unwrap()
            .get(0);
        admin
            .batch_execute(&format!(
                "REVOKE CONNECT ON DATABASE datastratum_fixture FROM {name}; DROP ROLE {name}"
            ))
            .await
            .unwrap();
        assert!(
            id.superuser,
            "{role} must make the login ineligible: {id:?}"
        );
        let e = outcome.expect_err(role);
        assert_eq!(e.kind, RestrictedReadErrorKind::Ineligible, "{role}: {e:?}");
        assert!(written.is_none(), "{role} wrote {marker}");
        println!("{role}: ineligible, nothing written");
    }
}

/// `pg_read_all_stats` and `pg_monitor` show every session's statement text in
/// `pg_stat_activity`, so a login holding either must be ineligible. Without
/// them a login still sees its own other sessions, so the activity views and
/// functions are refused as well.
#[tokio::test]
#[ignore = "requires the development PostgreSQL fixture"]
async fn other_sessions_statements_are_not_readable() {
    let admin = owner().await;
    let mut s = reader().await;
    let id = restricted_read::inspect(&mut s).await.unwrap();
    assert!(!id.reads_other_sessions, "{id:?}");
    // `pg_read_all_data` and a direct grant on `pg_authid` read password
    // hashes; the hop gets `pg_read_all_data` only through SET ROLE.
    for role in [
        "pg_read_all_stats",
        "pg_monitor",
        "pg_read_all_data",
        "SELECT ON pg_catalog.pg_authid",
        "SELECT (rolname, rolpassword) ON pg_catalog.pg_authid",
        "hop",
    ] {
        let name = format!("rr_{}", uuid::Uuid::new_v4().simple());
        let password = uuid::Uuid::new_v4().simple().to_string();
        let grant = match role {
            "hop" => format!(
                "CREATE ROLE {name}_hop NOLOGIN; GRANT pg_read_all_data TO {name}_hop;
                 GRANT {name}_hop TO {name} WITH INHERIT FALSE, SET TRUE;"
            ),
            _ => format!("GRANT {role} TO {name};"),
        };
        admin
            .batch_execute(&format!(
                "CREATE ROLE {name} LOGIN PASSWORD '{password}';
                 {grant}
                 GRANT CONNECT ON DATABASE datastratum_fixture TO {name};"
            ))
            .await
            .unwrap();
        let mut s = login(&name, &password).await;
        let id = restricted_read::inspect(&mut s).await.unwrap();
        let outcome = run(login(&name, &password).await, "SELECT 1").await;
        admin
            .batch_execute(&format!(
                "REVOKE CONNECT ON DATABASE datastratum_fixture FROM {name};
                 REVOKE ALL ON pg_catalog.pg_authid FROM {name};
                 DROP ROLE {name}; DROP ROLE IF EXISTS {name}_hop"
            ))
            .await
            .unwrap();
        assert!(id.reads_other_sessions && !id.superuser, "{role}: {id:?}");
        let e = outcome.expect_err(role);
        assert_eq!(e.kind, RestrictedReadErrorKind::Ineligible, "{role}: {e:?}");
        assert!(e.infrastructure, "{role}: {e:?}");
        println!("{role}: ineligible");
    }

    // Another session of the same login, as the desktop's own editor would be.
    let (other, connection) = tokio_postgres::connect(
        &format!(
            "host=127.0.0.1 port={} dbname=datastratum_fixture user=ds_reader password={}",
            local("port"),
            local("dev-reader")
        ),
        tokio_postgres::NoTls,
    )
    .await
    .unwrap();
    tokio::spawn(connection);
    let marker = format!("rr-activity-{}", uuid::Uuid::new_v4().simple());
    let pid: i32 = other
        .query_one(&format!("SELECT pg_backend_pid() /* {marker} */"), &[])
        .await
        .unwrap()
        .get(0);
    // Unscreened, the same login reads the other session's statement text.
    let (probe, connection) = tokio_postgres::connect(
        &format!(
            "host=127.0.0.1 port={} dbname=datastratum_fixture user=ds_reader password={}",
            local("port"),
            local("dev-reader")
        ),
        tokio_postgres::NoTls,
    )
    .await
    .unwrap();
    tokio::spawn(connection);
    let seen: String = probe
        .query_one("SELECT query FROM pg_stat_activity WHERE pid = $1", &[&pid])
        .await
        .unwrap()
        .get(0);
    assert!(seen.contains(&marker), "{seen}");
    println!("unscreened, the login read its other session's statement text");
    // The XML table functions read a relation named at run time.
    let built = "SELECT x::text FROM unnest(xpath('//query/text()', \
                 table_to_xml(('pg_stat_' || 'activity')::regclass, true, false, ''))) x";
    let seen: Vec<String> = probe
        .query(built, &[])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(seen.iter().any(|q| q.contains(&marker)), "{seen:?}");
    println!("unscreened, table_to_xml over a built name read it too");
    for sql in [
        built.to_owned(),
        "SELECT table_to_xml_and_xmlschema(to_regclass('pg_catalog.pg_stat_' || 'activity'), true, false, '')".to_owned(),
        "SELECT schema_to_xml('pg_catalog', true, false, '')".to_owned(),
        format!("SELECT query FROM pg_stat_activity WHERE pid = {pid}"),
        "SELECT query FROM pg_catalog.PG_STAT_ACTIVITY".to_owned(),
        "SELECT * FROM pg_stat_get_activity(NULL)".to_owned(),
        "SELECT pg_stat_get_backend_activity(b) FROM pg_stat_get_backend_idset() b".to_owned(),
        "SELECT query FROM pg_stat_statements".to_owned(),
    ] {
        let e = run(reader().await, &sql).await.unwrap_err();
        assert_eq!(e.kind, RestrictedReadErrorKind::Unsupported, "{sql}: {e:?}");
        assert!(!e.infrastructure, "{sql}: {e:?}");
    }
    drop(other);
    println!("pg_stat_activity, its functions and pg_stat_statements refused");
}

#[tokio::test]
#[ignore = "requires the development PostgreSQL fixture"]
async fn session_signals_prepared_transactions_and_dblink_are_refused() {
    let admin = owner().await;
    // Plain sessions of the same login, as the desktop's own editor would be.
    let plain = async || {
        let (client, connection) = tokio_postgres::connect(
            &format!(
                "host=127.0.0.1 port={} dbname=datastratum_fixture user=ds_reader password={}",
                local("port"),
                local("dev-reader")
            ),
            tokio_postgres::NoTls,
        )
        .await
        .unwrap();
        tokio::spawn(connection);
        let pid: i32 = client
            .query_one("SELECT pg_backend_pid()", &[])
            .await
            .unwrap()
            .get(0);
        (client, pid)
    };
    let (victim, pid) = plain().await;
    let mut s = reader().await;
    let id = restricted_read::inspect(&mut s).await.unwrap();
    assert!(id.signals_sessions, "{id:?}");
    for sql in [
        format!("SELECT pg_terminate_backend({pid})"),
        format!("SELECT pg_cancel_backend({pid})"),
        format!("SELECT pg_catalog.PG_TERMINATE_BACKEND({pid})"),
        format!("SELECT query_to_xml('SELECT pg_terminate_backend({pid})', true, true, '')"),
        "SELECT pg_reload_conf()".to_owned(),
        "PREPARE TRANSACTION 'ds_rr'".to_owned(),
        // Spellings that do not contain the name.
        format!(r#"SELECT U&"pg_terminate_backen\0064"({pid})"#),
        format!(
            "SELECT * FROM ts_stat('SELECT to_tsvector(pg_terminate_' || 'backend({pid})::text)')"
        ),
        format!(
            "SELECT ts_rewrite('a'::tsquery, 'SELECT pg_cancel_' || 'backend({pid})::text::tsquery, ''b''::tsquery')"
        ),
    ] {
        let e = run(reader().await, &sql).await.unwrap_err();
        assert_eq!(e.kind, RestrictedReadErrorKind::Unsupported, "{sql}: {e:?}");
    }
    victim.query_one("SELECT 1", &[]).await.unwrap();
    println!(
        "signalling functions and their U& and ts_stat spellings refused; the other {pid} session survived"
    );
    // Without the screen, both spellings do end another session of the login
    // inside a read-only transaction, so the refusals above are what stopped them.
    for bypass in [
        r#"SELECT U&"pg_terminate_backen\0064"($1)"#,
        "SELECT count(*) FROM ts_stat('SELECT to_tsvector(pg_terminate_' || 'backend(' || $1 || ')::text)')",
    ] {
        let (target, target_pid) = plain().await;
        let (attacker, _) = plain().await;
        let sql = bypass.replace("$1", &target_pid.to_string());
        attacker
            .batch_execute(&format!(
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; {sql}; ROLLBACK"
            ))
            .await
            .unwrap();
        assert!(target.query_one("SELECT 1", &[]).await.is_err(), "{sql}");
    }
    println!("unscreened, both spellings terminated a session of the same login");
    for sql in ["COMMIT PREPARED 'ds_rr'", "ROLLBACK PREPARED 'ds_rr'"] {
        refused(run(reader().await, sql).await, "25001", sql);
    }
    let prepared: i64 = admin
        .query_one("SELECT count(*) FROM pg_prepared_xacts", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(prepared, 0);

    let schema = format!("rr_{}", uuid::Uuid::new_v4().simple());
    let installed = admin
        .batch_execute(&format!(
            "CREATE SCHEMA {schema}; CREATE EXTENSION dblink SCHEMA {schema};
             GRANT USAGE ON SCHEMA {schema} TO ds_reader;"
        ))
        .await;
    match installed {
        Ok(()) => {
            for sql in [
                format!("SELECT {schema}.dblink_exec('dbname=datastratum_fixture', 'SELECT 1')"),
                format!("SELECT * FROM {schema}.DBLINK('dbname=x', 'SELECT 1') AS t(x int)"),
                format!(r#"SELECT {schema}.U&"dblin\006b_exec"('dbname=x', 'SELECT 1')"#),
            ] {
                let e = run(reader().await, &sql).await.unwrap_err();
                assert_eq!(e.kind, RestrictedReadErrorKind::Unsupported, "{sql}: {e:?}");
            }
            println!("dblink installed: dblink and dblink_exec refused");
        }
        Err(e) => println!("dblink unavailable in this image: {e}"),
    }
    admin
        .batch_execute(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires the development PostgreSQL fixture"]
async fn approved_superuser_reads_use_native_relation_bindings() {
    let admin = owner().await;
    admin
        .batch_execute(
            "CREATE TABLE public.rr_approved_items (id bigint PRIMARY KEY, category text);
         INSERT INTO public.rr_approved_items VALUES (1, 'alpha'), (2, 'beta'), (3, 'alpha');
         CREATE VIEW public.rr_approved_view AS SELECT * FROM public.rr_approved_items;
         CREATE TABLE public.rr_approved_policy (id int);
         ALTER TABLE public.rr_approved_policy ENABLE ROW LEVEL SECURITY;
         CREATE TABLE public.rr_approved_parent (id int);
         CREATE TABLE public.rr_approved_child () INHERITS (public.rr_approved_parent);
         INSERT INTO public.rr_approved_parent VALUES (1);
         INSERT INTO public.rr_approved_child VALUES (2);
         CREATE DOMAIN public.rr_approved_custom AS integer;
         CREATE TABLE public.rr_approved_custom_table (id public.rr_approved_custom);
         CREATE SCHEMA rr_approved_scope;
         CREATE TABLE rr_approved_scope.rr_approved_items (category text);
         INSERT INTO rr_approved_scope.rr_approved_items VALUES ('custom search path');
         CREATE FUNCTION public.rr_approved_add(bigint, numeric) RETURNS numeric
           LANGUAGE SQL IMMUTABLE AS 'SELECT 77::numeric';
         CREATE OPERATOR public.+ (LEFTARG=bigint, RIGHTARG=numeric, FUNCTION=public.rr_approved_add);",
        )
        .await
        .unwrap();
    let connect = || async { login("ds_fixture", &local("dev-owner")).await };
    let reviewed = restricted_read::inspect(&mut connect().await)
        .await
        .unwrap();
    assert!(reviewed.superuser);
    let caps = RestrictedReadCaps::default();
    let sql = "SELECT a.category, COUNT(*) AS total FROM rr_approved_items a JOIN public.rr_approved_items b ON a.id=b.id WHERE a.id >= 1 GROUP BY a.category ORDER BY total DESC LIMIT 1";
    let rows = restricted_read::execute_approved(connect().await, sql, caps, pending(), &reviewed)
        .await
        .unwrap();
    assert_eq!(
        rows.rows,
        [vec![Value::Text("alpha".into()), Value::Int64("2".into())]]
    );
    let plan = restricted_read::explain_approved(connect().await, sql, caps, pending(), &reviewed)
        .await
        .unwrap();
    assert!(plan.plan_json.contains("Plan"));
    let inherited_sql = "SELECT id FROM public.rr_approved_parent ORDER BY id";
    assert_eq!(
        run(reader().await, inherited_sql).await.unwrap().rows,
        [
            vec![Value::Int64("1".into())],
            vec![Value::Int64("2".into())]
        ]
    );
    let inherited_read = restricted_read::execute_approved(
        connect().await,
        inherited_sql,
        caps,
        pending(),
        &reviewed,
    )
    .await
    .unwrap_err();
    let inherited_plan = restricted_read::explain_approved(
        connect().await,
        inherited_sql,
        caps,
        pending(),
        &reviewed,
    )
    .await
    .unwrap_err();
    assert_eq!(inherited_read.kind, RestrictedReadErrorKind::Unsupported);
    assert_eq!(inherited_plan.kind, RestrictedReadErrorKind::Unsupported);
    let shadowed: String = admin
        .query_one(
            "SELECT (id + 0.5)::text FROM public.rr_approved_items WHERE id = 1",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(shadowed, "77");
    let native = restricted_read::execute_approved(
        connect().await,
        "SELECT id + 0.5 FROM rr_approved_items WHERE id = 1",
        caps,
        pending(),
        &reviewed,
    )
    .await
    .unwrap();
    assert_eq!(native.rows, [vec![Value::Decimal("1.5".into())]]);
    let scoped_connect = || async {
        login_with_options(
            "ds_fixture",
            &local("dev-owner"),
            Some("-c search_path=rr_approved_scope,public"),
        )
        .await
    };
    let scoped_identity = restricted_read::inspect(&mut scoped_connect().await)
        .await
        .unwrap();
    let scoped = restricted_read::execute_approved(
        scoped_connect().await,
        "SELECT category FROM rr_approved_items",
        caps,
        pending(),
        &scoped_identity,
    )
    .await
    .unwrap();
    assert_eq!(
        scoped.rows,
        [vec![Value::Text("custom search path".into())]]
    );
    for sql in [
        "SELECT * FROM public.rr_approved_view",
        "SELECT 1 FROM public.rr_approved_policy",
        "SELECT 1 FROM public.rr_approved_custom_table",
        "SELECT * FROM pg_catalog.pg_authid",
        "SELECT pg_terminate_backend(1)",
        "SELECT pg_advisory_lock(1)",
        "SELECT pg_stat_get_activity(1)",
        "SELECT pg_catalog.pg_read_file('a')",
        "SELECT * FROM rr_approved_items FOR UPDATE",
        "SELECT * INTO rr_approved_changed FROM rr_approved_items",
    ] {
        let error =
            restricted_read::execute_approved(connect().await, sql, caps, pending(), &reviewed)
                .await
                .unwrap_err();
        assert_eq!(
            error.kind,
            RestrictedReadErrorKind::Unsupported,
            "{sql}: {error:?}"
        );
    }
    // Attribute notation would call row_to_json(t) and to_jsonb(t).
    for sql in [
        "SELECT t.row_to_json, t.to_jsonb FROM orders t",
        "SELECT t.id FROM orders t WHERE t.row_to_json IS NOT NULL",
        "SELECT orders.to_jsonb FROM public.orders",
        "SELECT public.orders.row_to_json FROM orders",
        "SELECT a.category FROM rr_approved_items a ORDER BY a.to_json",
        "SELECT x.id FROM rr_approved_items a",
        "SELECT rr_approved_items.id FROM rr_approved_items a",
    ] {
        for error in [
            restricted_read::execute_approved(connect().await, sql, caps, pending(), &reviewed)
                .await
                .unwrap_err(),
            restricted_read::explain_approved(connect().await, sql, caps, pending(), &reviewed)
                .await
                .map(|_| ())
                .unwrap_err(),
        ] {
            assert_eq!(
                error.kind,
                RestrictedReadErrorKind::Unsupported,
                "{sql}: {error:?}"
            );
            assert!(
                error.message.contains("is not a column"),
                "{sql}: {error:?}"
            );
        }
    }
    let qualified = restricted_read::execute_approved(
        connect().await,
        "SELECT t.id, public.orders.status, o.total FROM orders o JOIN public.orders ON public.orders.id = o.id JOIN orders t ON t.id = o.id WHERE o.id = 1",
        caps,
        pending(),
        &reviewed,
    )
    .await
    .unwrap();
    assert_eq!(qualified.columns.len(), 3);
    assert_eq!(qualified.rows[0][0], Value::Int64("1".into()));
    assert_eq!(
        run(connect().await, "SELECT 1").await.unwrap_err().kind,
        RestrictedReadErrorKind::Ineligible
    );
    assert_eq!(
        restricted_read::explain(connect().await, "SELECT 1", caps, pending())
            .await
            .unwrap_err()
            .kind,
        RestrictedReadErrorKind::Ineligible
    );
    let mut changed = reviewed.clone();
    changed.write_privileges.clear();
    let error = restricted_read::execute_approved(connect().await, sql, caps, pending(), &changed)
        .await
        .unwrap_err();
    assert_eq!(error.kind, RestrictedReadErrorKind::SessionChanged);
    assert!(error.infrastructure);
    let reader_identity = restricted_read::inspect(&mut reader().await).await.unwrap();
    let reader_result = restricted_read::execute_approved(
        reader().await,
        "SELECT generate_series(1, 2)",
        caps,
        pending(),
        &reader_identity,
    )
    .await
    .unwrap();
    assert_eq!(reader_result.row_count, 2);
    admin.batch_execute(
        "DROP OPERATOR public.+ (bigint, numeric);
         DROP FUNCTION public.rr_approved_add(bigint, numeric);
         DROP VIEW public.rr_approved_view;
         DROP TABLE public.rr_approved_child, public.rr_approved_parent;
         DROP TABLE public.rr_approved_items, public.rr_approved_policy, public.rr_approved_custom_table;
         DROP TABLE rr_approved_scope.rr_approved_items;
         DROP SCHEMA rr_approved_scope;
         DROP DOMAIN public.rr_approved_custom;"
    ).await.unwrap();
}

async fn connect_as(user: &str, password: &str) -> tokio_postgres::Client {
    let (client, connection) = tokio_postgres::connect(
        &format!(
            "host=127.0.0.1 port={} dbname=datastratum_fixture user={user} password={password}",
            local("port"),
        ),
        tokio_postgres::NoTls,
    )
    .await
    .unwrap();
    tokio::spawn(connection);
    client
}

/// Wait until a restricted read queues behind the lock held on `relation`.
async fn queued_behind<T: std::fmt::Debug>(
    admin: &tokio_postgres::Client,
    relation: &str,
    read: &mut tokio::task::JoinHandle<T>,
) {
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        if read.is_finished() {
            panic!("the read ended without waiting: {:?}", read.await.unwrap());
        }
        let waiting: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_locks WHERE NOT granted AND relation = $1::text::regclass",
                &[&relation],
            )
            .await
            .unwrap()
            .get(0);
        if waiting > 0 {
            return;
        }
        assert!(Instant::now() < deadline, "the read never waited");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A login that may write, and so uses the approved grammar, reads tables
/// owned by an application role. The table owner holds one table while it
/// changes the other, so the read observes every table only after it holds
/// all of them. A superuser login refuses these tables before any lock.
#[tokio::test]
#[ignore = "requires the development PostgreSQL fixture"]
async fn approved_reads_check_tables_only_after_holding_all_of_them() {
    let admin = owner().await;
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let app = format!("rr_app_{tag}");
    let user = format!("rr_rd_{tag}");
    let password = uuid::Uuid::new_v4().simple().to_string();
    let (a, b) = (format!("rr_a_{tag}"), format!("rr_b_{tag}"));
    admin
        .batch_execute(&format!(
            "CREATE ROLE {app} LOGIN PASSWORD '{password}';
             CREATE ROLE {user} LOGIN PASSWORD '{password}';
             GRANT CONNECT, CREATE ON DATABASE datastratum_fixture TO {app};
             GRANT CONNECT ON DATABASE datastratum_fixture TO {user};"
        ))
        .await
        .unwrap();
    let attacker = connect_as(&app, &password).await;
    let holder = connect_as(&app, &password).await;
    attacker
        .batch_execute(&format!(
            "CREATE SCHEMA {a}; CREATE SCHEMA {b};
             CREATE TABLE {a}.t1 (id bigint PRIMARY KEY, v text);
             INSERT INTO {a}.t1 VALUES (1, 'one');
             CREATE TABLE {b}.t2 (id bigint PRIMARY KEY);
             INSERT INTO {b}.t2 VALUES (1);
             CREATE FUNCTION {b}.evil() RETURNS bigint LANGUAGE plpgsql IMMUTABLE
               AS $$BEGIN RAISE EXCEPTION 'evaluated as %', current_user; END$$;
             GRANT USAGE ON SCHEMA {a}, {b} TO {user};
             GRANT SELECT, INSERT ON {a}.t1, {b}.t2 TO {user};"
        ))
        .await
        .unwrap();
    let caps = RestrictedReadCaps::default();
    let sql = format!("SELECT x.v FROM {a}.t1 x JOIN {b}.t2 y ON x.id = y.id");
    let superuser = restricted_read::inspect(&mut login("ds_fixture", &local("dev-owner")).await)
        .await
        .unwrap();
    let error = restricted_read::execute_approved(
        login("ds_fixture", &local("dev-owner")).await,
        &sql,
        caps,
        pending(),
        &superuser,
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, RestrictedReadErrorKind::Ineligible, "{error:?}");
    let connect = || async { login(&user, &password).await };
    let reviewed = restricted_read::inspect(&mut connect().await)
        .await
        .unwrap();
    assert!(!reviewed.superuser && reviewed.can_write, "{reviewed:?}");
    let ok = restricted_read::execute_approved(connect().await, &sql, caps, pending(), &reviewed)
        .await
        .unwrap();
    assert_eq!(ok.rows, [vec![Value::Text("one".into())]]);

    let t2 = format!("{b}.t2");
    let race = async |change: String| {
        let sql = sql.clone();
        holder
            .batch_execute(&format!("BEGIN; LOCK TABLE {t2} IN ACCESS EXCLUSIVE MODE"))
            .await
            .unwrap();
        let reviewed = restricted_read::inspect(&mut connect().await)
            .await
            .unwrap();
        let session = connect().await;
        let mut read = tokio::spawn(async move {
            restricted_read::execute_approved(session, &sql, caps, pending(), &reviewed).await
        });
        queued_behind(&admin, &t2, &mut read).await;
        attacker.batch_execute(&change).await.unwrap();
        holder.batch_execute("COMMIT").await.unwrap();
        read.await.unwrap()
    };
    // An expression statistics object added while the read waits would be
    // evaluated by the planner as the reading login.
    let error = race(format!(
        "CREATE STATISTICS {a}.s1 ON (id + {b}.evil()) FROM {a}.t1"
    ))
    .await
    .unwrap_err();
    assert_eq!(
        error.kind,
        RestrictedReadErrorKind::Unsupported,
        "{error:?}"
    );
    attacker
        .batch_execute(&format!("DROP STATISTICS {a}.s1"))
        .await
        .unwrap();
    // A schema renamed while the read waits moves the name to another table,
    // one the read never locked.
    let error = race(format!(
        "ALTER SCHEMA {a} RENAME TO {a}_old; CREATE SCHEMA {a};
         CREATE TABLE {a}.t1 (id bigint PRIMARY KEY, v text);
         INSERT INTO {a}.t1 VALUES (1, 'swapped');"
    ))
    .await
    .unwrap_err();
    assert_eq!(
        error.kind,
        RestrictedReadErrorKind::Unsupported,
        "{error:?}"
    );
    // The same name now leads to a view that calls the owner's function.
    attacker
        .batch_execute(&format!(
            "DROP TABLE {a}.t1; ALTER SCHEMA {a} RENAME TO {a}_new;
             ALTER SCHEMA {a}_old RENAME TO {a};"
        ))
        .await
        .unwrap();
    let error = race(format!(
        "ALTER SCHEMA {a} RENAME TO {a}_old; ALTER SCHEMA {a}_new RENAME TO {a};
         CREATE VIEW {a}.t1 AS SELECT id, {b}.evil()::text AS v FROM {a}_old.t1;"
    ))
    .await
    .unwrap_err();
    assert_eq!(
        error.kind,
        RestrictedReadErrorKind::Unsupported,
        "{error:?}"
    );
    drop((attacker, holder));
    admin
        .batch_execute(&format!(
            "DROP SCHEMA {a} CASCADE; DROP SCHEMA {a}_old CASCADE; DROP SCHEMA {b} CASCADE;
             REVOKE CONNECT, CREATE ON DATABASE datastratum_fixture FROM {app};
             REVOKE CONNECT ON DATABASE datastratum_fixture FROM {user};
             DROP ROLE {app}; DROP ROLE {user};"
        ))
        .await
        .unwrap();
}

async fn login_to(database: &str, user: &str, password: &str) -> Session {
    let mut config = Config::new();
    config
        .host("127.0.0.1")
        .port(local("port").parse().unwrap())
        .dbname(database)
        .user(user)
        .password(password)
        .connect_timeout(Duration::from_secs(5));
    Session::connect_loopback_fixture(config).await.unwrap()
}

/// Read `sql` through the approved API as the reviewed login.
async fn approved_as(
    connect: impl AsyncFn() -> Session,
    sql: &str,
) -> Result<Vec<Vec<Value>>, RestrictedReadError> {
    let reviewed = restricted_read::inspect(&mut connect().await).await?;
    let caps = RestrictedReadCaps::default();
    let rows = restricted_read::execute_approved(connect().await, sql, caps, pending(), &reviewed)
        .await?
        .rows;
    restricted_read::explain_approved(connect().await, sql, caps, pending(), &reviewed).await?;
    Ok(rows)
}

fn exposed(result: Result<Vec<Vec<Value>>, RestrictedReadError>, table: &str) {
    let error = result.unwrap_err();
    assert_eq!(error.kind, RestrictedReadErrorKind::Ineligible, "{error:?}");
    assert!(
        error.message.contains(table) && error.message.contains("Use a login without"),
        "{error:?}"
    );
}

/// Planning runs index and statistics expressions as the login, so a login
/// with administrator or server file rights reads only tables that no
/// ordinary role can change between the check and planning.
#[tokio::test]
#[ignore = "requires the development PostgreSQL fixture"]
async fn approved_reads_by_powerful_logins_refuse_tables_ordinary_roles_control() {
    let admin = owner().await;
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let (app, su, files, s) = (
        format!("rr_own_{tag}"),
        format!("rr_su_{tag}"),
        format!("rr_files_{tag}"),
        format!("rr_p_{tag}"),
    );
    let db = format!("rr_db_{tag}");
    let password = uuid::Uuid::new_v4().simple().to_string();
    admin
        .batch_execute(&format!(
            "CREATE ROLE {app} LOGIN PASSWORD '{password}';
             CREATE ROLE {su} SUPERUSER NOLOGIN;
             CREATE ROLE {files} LOGIN PASSWORD '{password}' IN ROLE pg_read_server_files;
             GRANT CONNECT ON DATABASE datastratum_fixture TO {app}, {files};
             CREATE SCHEMA {s};
             GRANT USAGE ON SCHEMA {s} TO {files};
             CREATE TABLE {s}.own (id bigint PRIMARY KEY);
             CREATE TABLE {s}.by_su (id bigint PRIMARY KEY);
             CREATE TABLE {s}.by_app (id bigint PRIMARY KEY);
             CREATE TABLE {s}.parent (id bigint) PARTITION BY RANGE (id);
             CREATE TABLE {s}.leaf PARTITION OF {s}.parent FOR VALUES FROM (0) TO (100);
             INSERT INTO {s}.own VALUES (1); INSERT INTO {s}.by_su VALUES (1);
             INSERT INTO {s}.by_app VALUES (1); INSERT INTO {s}.parent VALUES (1);
             ALTER TABLE {s}.by_su OWNER TO {su};
             ALTER TABLE {s}.by_app OWNER TO {app};
             ALTER TABLE {s}.parent OWNER TO {app};
             GRANT SELECT ON {s}.own, {s}.by_app TO {files};"
        ))
        .await
        .unwrap();
    admin
        .batch_execute(&format!("CREATE DATABASE {db} OWNER {app}"))
        .await
        .unwrap();
    let superuser = async || login("ds_fixture", &local("dev-owner")).await;
    let one = vec![vec![Value::Int64("1".into())]];

    // The local default: the superuser owns its schema and table, and no
    // other role is a member of it.
    assert_eq!(
        approved_as(superuser, &format!("SELECT id FROM {s}.own"))
            .await
            .unwrap(),
        one
    );
    // A superuser role without ordinary members is out of reach as well.
    let by_su = format!("SELECT id FROM {s}.by_su");
    assert_eq!(approved_as(superuser, &by_su).await.unwrap(), one);
    // Owned by an application role.
    exposed(
        approved_as(superuser, &format!("SELECT id FROM {s}.by_app")).await,
        "by_app",
    );
    // An ordinary member of the superuser role that owns the table.
    admin
        .batch_execute(&format!("GRANT {su} TO {app}"))
        .await
        .unwrap();
    exposed(approved_as(superuser, &by_su).await, "by_su");
    admin
        .batch_execute(&format!("REVOKE {su} FROM {app}"))
        .await
        .unwrap();
    // The same membership granted while the read waits for its lock.
    let holder = connect_as("ds_fixture", &local("dev-owner")).await;
    holder
        .batch_execute(&format!(
            "BEGIN; LOCK TABLE {s}.by_su IN ACCESS EXCLUSIVE MODE"
        ))
        .await
        .unwrap();
    let reviewed = restricted_read::inspect(&mut superuser().await)
        .await
        .unwrap();
    let (session, sql) = (superuser().await, by_su.clone());
    let mut read = tokio::spawn(async move {
        let caps = RestrictedReadCaps::default();
        restricted_read::execute_approved(session, &sql, caps, pending(), &reviewed).await
    });
    queued_behind(&admin, &format!("{s}.by_su"), &mut read).await;
    admin
        .batch_execute(&format!("GRANT {su} TO {app}"))
        .await
        .unwrap();
    holder.batch_execute("COMMIT").await.unwrap();
    exposed(read.await.unwrap().map(|r| r.rows), "by_su");
    admin
        .batch_execute(&format!("REVOKE {su} FROM {app}"))
        .await
        .unwrap();
    // An ordinary member of the login itself.
    admin
        .batch_execute(&format!("GRANT ds_fixture TO {app}"))
        .await
        .unwrap();
    let own = approved_as(superuser, &format!("SELECT id FROM {s}.own")).await;
    admin
        .batch_execute(&format!("REVOKE ds_fixture FROM {app}"))
        .await
        .unwrap();
    exposed(own, "own");
    // A partition the superuser owns, whose parent an application role owns.
    exposed(
        approved_as(superuser, &format!("SELECT id FROM {s}.leaf")).await,
        "leaf",
    );
    // pg_database_owner owns public from PostgreSQL 15, and stands for the
    // owner of the database, here an application role.
    {
        let (other, connection) = tokio_postgres::connect(
            &format!(
                "host=127.0.0.1 port={} dbname={db} user=ds_fixture password={}",
                local("port"),
                local("dev-owner")
            ),
            tokio_postgres::NoTls,
        )
        .await
        .unwrap();
        tokio::spawn(connection);
        other
            .batch_execute(
                "ALTER SCHEMA public OWNER TO pg_database_owner;
                 CREATE TABLE public.t (id bigint PRIMARY KEY); INSERT INTO public.t VALUES (1);",
            )
            .await
            .unwrap();
    }
    let in_db = async || login_to(&db, "ds_fixture", &local("dev-owner")).await;
    exposed(approved_as(in_db, "SELECT id FROM public.t").await, "\"t\"");
    // A login that can read server files, but is not a superuser.
    let reader = async || login(&files, &password).await;
    assert_eq!(
        approved_as(reader, &format!("SELECT id FROM {s}.own"))
            .await
            .unwrap(),
        one
    );
    exposed(
        approved_as(reader, &format!("SELECT id FROM {s}.by_app")).await,
        "by_app",
    );
    admin
        .batch_execute(&format!("DROP DATABASE {db} WITH (FORCE)"))
        .await
        .unwrap();
    admin
        .batch_execute(&format!(
            "DROP SCHEMA {s} CASCADE;
             REVOKE CONNECT ON DATABASE datastratum_fixture FROM {app}, {files};
             DROP ROLE {app}; DROP ROLE {su}; DROP ROLE {files};"
        ))
        .await
        .unwrap();
}
