//! Native refusals of the restricted read service on MySQL 8.4 and MariaDB 11.4.
//! Run `python3 crates/mysql/tests/restricted_read_fixture.py`.
use datastratum_core::{
    RestrictedReadCaps, RestrictedReadError, RestrictedReadErrorKind, RestrictedReadResult,
    RestrictedTruncation, Value,
};
use datastratum_mysql::{Family, MysqlConnection, Packets, restricted_read};
use std::{
    env, fs,
    future::pending,
    path::PathBuf,
    time::{Duration, Instant},
};

struct Fixture {
    family: Family,
    port: u16,
    password: String,
    ca: Vec<u8>,
}
impl Fixture {
    fn load() -> Self {
        let root = PathBuf::from(env::var_os("DS_RR_ROOT").unwrap());
        Self {
            family: if env::var("DS_RR_FAMILY").unwrap() == "mysql" {
                Family::Mysql
            } else {
                Family::Mariadb
            },
            port: env::var("DS_RR_PORT").unwrap().parse().unwrap(),
            password: fs::read_to_string(root.join("reader"))
                .unwrap()
                .trim_end()
                .to_owned(),
            ca: fs::read(root.join("ca.crt")).unwrap(),
        }
    }
    async fn login(&self, user: &str) -> MysqlConnection {
        MysqlConnection::connect_via(
            self.family,
            "127.0.0.1",
            self.port,
            "datastratum_fixture",
            user,
            self.password.as_bytes(),
            Some(&self.ca),
            None,
            Packets::RestrictedRead,
        )
        .await
        .unwrap()
    }
    async fn run(
        &self,
        user: &str,
        sql: &str,
    ) -> Result<RestrictedReadResult, RestrictedReadError> {
        restricted_read::execute(
            self.login(user).await,
            sql,
            RestrictedReadCaps::default(),
            pending(),
        )
        .await
    }
    /// Without the keyword screen: the read-only transaction alone must refuse.
    async fn raw(
        &self,
        user: &str,
        sql: &str,
    ) -> Result<RestrictedReadResult, RestrictedReadError> {
        restricted_read::execute_unscreened(
            self.login(user).await,
            sql,
            RestrictedReadCaps::default(),
            pending(),
        )
        .await
    }
}
fn caps(rows: u32, bytes: u32, seconds: u32) -> RestrictedReadCaps {
    RestrictedReadCaps {
        max_rows: rows,
        max_bytes: bytes,
        timeout_seconds: seconds,
    }
}
fn refused(result: Result<RestrictedReadResult, RestrictedReadError>, codes: &[i32], case: &str) {
    let e = result.expect_err(case);
    assert!(
        e.kind == RestrictedReadErrorKind::Refused
            && e.native_code.is_some_and(|c| codes.contains(&c)),
        "{case}: {e:?}"
    );
    println!(
        "{case}: refused natively [{} SQLSTATE {}]",
        e.native_code.unwrap(),
        e.sqlstate.unwrap_or_default()
    );
}

#[tokio::test]
#[ignore = "run crates/mysql/tests/restricted_read_fixture.py"]
async fn restricted_reads_are_enforced_natively() {
    let f = Fixture::load();
    let ok = f
        .run(
            "ds_rr_reader",
            "SELECT id, note, amount FROM rr_probe ORDER BY id DESC",
        )
        .await
        .unwrap();
    assert_eq!(ok.rows[0][0], Value::UInt64("18446744073709551615".into()));
    assert_eq!(
        ok.rows[0][2],
        Value::Decimal("12345678901234567890.0123456789".into())
    );
    assert_eq!(ok.rows[1][1], Value::Null);
    let mut c = f.login("ds_rr_reader").await;
    let id = restricted_read::inspect(&mut c).await.unwrap();
    // EXECUTE lets a directly called routine write in its own transaction.
    assert!(!id.superuser && id.can_write, "{id:?}");
    assert!(
        id.write_privileges
            .contains(&"EXECUTE on datastratum_fixture".to_owned()),
        "{id:?}"
    );
    println!("reader EXECUTE reported as write-capable");
    let mut c = f.login("ds_rr_writer").await;
    let id = restricted_read::inspect(&mut c).await.unwrap();
    assert!(id.can_write && !id.superuser, "{id:?}");
    println!(
        "{} writer privileges: {:?}",
        id.server_version, id.write_privileges
    );

    // 1792 / SQLSTATE 25006: the read-only transaction, not missing privileges.
    for (case, sql) in [
        ("INSERT", "INSERT INTO rr_probe VALUES (5, 'x', 0)"),
        ("UPDATE", "UPDATE rr_probe SET note = 'x'"),
        ("DELETE", "DELETE FROM rr_probe"),
        ("CREATE TABLE", "CREATE TABLE rr_made(id INT)"),
        ("ALTER TABLE", "ALTER TABLE rr_probe ADD COLUMN extra INT"),
        ("DROP TABLE", "DROP TABLE rr_probe"),
        ("stored function write", "SELECT rr_stamp()"),
        ("stored procedure write", "CALL rr_write()"),
    ] {
        refused(f.raw("ds_rr_writer", sql).await, &[1792, 1290], case);
    }
    let e = f.raw("ds_rr_writer", "SET TRANSACTION READ WRITE").await;
    refused(
        e,
        &[1568],
        "SET TRANSACTION READ WRITE inside the transaction",
    );
    refused(
        f.raw(
            "ds_rr_writer",
            "COMMIT; INSERT INTO rr_probe VALUES (6, 'x', 0)",
        )
        .await,
        &[1064],
        "COMMIT followed by a second statement",
    );
    for end in ["COMMIT", "ROLLBACK"] {
        let e = f.raw("ds_rr_writer", end).await.unwrap_err();
        assert_eq!(
            e.kind,
            RestrictedReadErrorKind::SessionChanged,
            "{end}: {e:?}"
        );
        println!("{end}: withheld after the transaction ended");
    }
    let e = f
        .raw("ds_rr_writer", "SET SESSION TRANSACTION READ WRITE")
        .await
        .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::SessionChanged, "{e:?}");
    println!("SET SESSION TRANSACTION READ WRITE: withheld");
    // The keyword screen keeps routines, session and server commands away
    // from the server. rr_commit would commit its row in its own transaction.
    for sql in [
        "CALL rr_commit()",
        "/* x */ call rr_commit()",
        "/*!50000 CALL rr_commit() */",
        "KILL QUERY 1",
        "SET GLOBAL net_read_timeout = 77",
        "DO SLEEP(1)",
        "HANDLER rr_probe OPEN",
        "PREPARE s FROM 'SELECT 1'",
        "INSERT INTO rr_probe VALUES (7, 'x', 0)",
        "COMMIT",
    ] {
        let e = f.run("ds_rr_reader", sql).await.unwrap_err();
        assert_eq!(e.kind, RestrictedReadErrorKind::Unsupported, "{sql}: {e:?}");
    }
    println!("CALL, KILL, SET, DO, HANDLER, PREPARE and writes refused before reaching the server");
    // A truncated result is still checked: this procedure switches to a
    // read-write transaction before returning 300 rows.
    let e = restricted_read::execute_unscreened(
        f.login("ds_rr_writer").await,
        "CALL rr_rows()",
        caps(10, 64 * 1024, 30),
        pending(),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::SessionChanged, "{e:?}");
    println!("truncated result withheld after the transaction mode changed");
    refused(
        f.run("ds_rr_reader", "SELECT secret FROM rr_private").await,
        &[1142],
        "unprivileged SELECT",
    );
    refused(
        f.run(
            "ds_rr_reader",
            "SELECT note FROM rr_probe INTO OUTFILE '/tmp/rr-out'",
        )
        .await,
        &[1045, 1227, 1290],
        "SELECT INTO OUTFILE without FILE",
    );
    let e = f
        .run("ds_rr_reader", "SELECT * FROM rr_probe WHERE id = ?")
        .await
        .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Parameters);
    refused(
        f.run("ds_rr_writer", "SELECT id FROM rr_probe FOR UPDATE")
            .await,
        &[1792],
        "SELECT FOR UPDATE",
    );

    // Caps.
    let r = restricted_read::execute(
        f.login("ds_rr_reader").await,
        "SELECT 1 FROM information_schema.COLUMNS a, information_schema.COLUMNS b",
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
        f.login("ds_rr_reader").await,
        "SELECT 1 FROM information_schema.COLUMNS a, information_schema.COLUMNS b LIMIT 50000",
        caps(10, 64 * 1024, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(
        (r.row_count, r.truncated),
        (10, Some(RestrictedTruncation::Rows))
    );
    let r = restricted_read::execute(
        f.login("ds_rr_reader").await,
        "SELECT REPEAT('x', 1000) FROM information_schema.COLUMNS LIMIT 50",
        caps(200, 4096, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(r.truncated, Some(RestrictedTruncation::Bytes));
    assert!(r.encoded_bytes <= 4096, "{}", r.encoded_bytes);
    println!("row cap and byte cap truncated explicitly");
    // A row over 16 KiB: the byte cap, not the packet limit, decides.
    let wide = "SELECT REPEAT('x', 20000) AS wide";
    let r = restricted_read::execute(
        f.login("ds_rr_reader").await,
        wide,
        caps(200, 64 * 1024, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!((r.row_count, r.truncated), (1, None), "{r:?}");
    assert_eq!(r.rows[0][0], Value::Text("x".repeat(20000)));
    let r = restricted_read::execute(
        f.login("ds_rr_reader").await,
        wide,
        caps(200, 8 * 1024, 30),
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(
        (r.row_count, r.truncated),
        (0, Some(RestrictedTruncation::Bytes)),
        "{r:?}"
    );
    // A row over the 1 MiB packet limit fails while the statement runs, and the
    // statement chose it, so it is not an infrastructure failure.
    for (predicate, large) in [("1 = 1", true), ("1 = 0", false)] {
        let sql = format!("SELECT IF({predicate}, REPEAT('x', 2000000), 'small') AS probe");
        let outcome = restricted_read::execute(
            f.login("ds_rr_reader").await,
            &sql,
            caps(200, 64 * 1024, 30),
            pending(),
        )
        .await;
        match outcome {
            Err(e) if large => {
                assert_eq!(e.kind, RestrictedReadErrorKind::TooLarge, "{e:?}");
                assert!(!e.infrastructure, "{e:?}");
            }
            Ok(r) if !large => assert_eq!(r.rows[0][0], Value::Text("small".into())),
            other => panic!("{sql}: {other:?}"),
        }
    }
    println!("a 20000-byte row read whole or truncated by bytes; a 2 MB row is too_large");
    let started = Instant::now();
    let e = restricted_read::execute(
        f.login("ds_rr_reader").await,
        "SELECT SLEEP(20)",
        caps(200, 4096, 2),
        pending(),
    )
    .await;
    // MySQL's MAX_EXECUTION_TIME interrupts SLEEP with a result of 1; MariaDB raises 1969.
    match &e {
        Ok(r) => assert_eq!(r.rows[0][0], Value::Int64("1".into()), "{r:?}"),
        Err(e) => assert!(
            e.kind == RestrictedReadErrorKind::Timeout
                || e.native_code == Some(1969)
                || e.native_code == Some(3024),
            "{e:?}"
        ),
    }
    assert!(
        started.elapsed() < Duration::from_secs(7),
        "{:?}",
        started.elapsed()
    );
    println!(
        "time cap: {:?} after {:?}",
        e.map(|r| r.rows).map_err(|e| e.to_string()),
        started.elapsed()
    );
    let started = Instant::now();
    let e = restricted_read::execute(
        f.login("ds_rr_reader").await,
        "SELECT COUNT(*) FROM information_schema.COLUMNS a, information_schema.COLUMNS b, information_schema.COLUMNS c",
        caps(200, 4096, 2),
        pending(),
    )
    .await
    .unwrap_err();
    assert!(
        e.kind == RestrictedReadErrorKind::Timeout || matches!(e.native_code, Some(3024 | 1969)),
        "{e:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(7),
        "{:?}",
        started.elapsed()
    );
    println!(
        "time cap on a long SELECT: {e} after {:?}",
        started.elapsed()
    );
    let started = Instant::now();
    let e = restricted_read::execute(
        f.login("ds_rr_reader").await,
        "SELECT SLEEP(20)",
        caps(200, 4096, 30),
        tokio::time::sleep(Duration::from_millis(500)),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(5));
    println!("caller cancellation: {e} after {:?}", started.elapsed());

    let plan = restricted_read::explain(
        f.login("ds_rr_writer").await,
        "INSERT INTO rr_probe SELECT 100, 'x', 0",
        RestrictedReadCaps::default(),
        pending(),
    )
    .await;
    println!(
        "explain INSERT: {:?}",
        plan.as_ref()
            .map(|p| p.plan_json.len())
            .map_err(|e| e.to_string())
    );
    let started = Instant::now();
    let plan = restricted_read::explain(
        f.login("ds_rr_reader").await,
        "SELECT SLEEP(5), id FROM rr_probe",
        RestrictedReadCaps::default(),
        pending(),
    )
    .await
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(4) && plan.plan_json.contains("rr_probe"));
    for smuggled in [
        "ANALYZE SELECT 1",
        "SELECT 1; SELECT 2",
        "ANALYZE TABLE rr_probe",
    ] {
        assert!(
            restricted_read::explain(
                f.login("ds_rr_reader").await,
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

    let e = f.run("ds_rr_super", "SELECT 1").await.unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Ineligible, "{e:?}");
    // Refused before the statement reached the server: no grant budget is spent.
    assert!(e.infrastructure, "{e:?}");
    println!("an account with SUPER is ineligible");
    // SELECT on all databases, on `sys` or on the account table reads other
    // accounts' statements through `sys.x$session` or their password hashes.
    for user in [
        "ds_rr_process",
        "ds_rr_replica",
        "ds_rr_binlog",
        "ds_rr_global",
        "ds_rr_sys",
        "ds_rr_accounts",
    ] {
        let mut c = f.login(user).await;
        let id = restricted_read::inspect(&mut c).await.unwrap();
        assert!(id.reads_other_sessions && !id.superuser, "{user}: {id:?}");
        let e = f
            .run(user, "SELECT user, current_statement FROM sys.x$session")
            .await
            .unwrap_err();
        assert_eq!(e.kind, RestrictedReadErrorKind::Ineligible, "{user}: {e:?}");
        assert!(e.infrastructure, "{user}: {e:?}");
    }
    let mut c = f.login("ds_rr_reader").await;
    assert!(
        !restricted_read::inspect(&mut c)
            .await
            .unwrap()
            .reads_other_sessions
    );
    println!(
        "accounts with PROCESS, REPLICATION SLAVE, REPLICATION CLIENT, global SELECT, SELECT on sys or on mysql.user are ineligible"
    );
}

#[tokio::test]
#[ignore = "run crates/mysql/tests/restricted_read_fixture.py"]
async fn hints_and_other_session_reports_are_refused_before_the_server() {
    let f = Fixture::load();
    let mariadb = f.family == Family::Mariadb;
    // A statement-level hint replaces the session's MAX_EXECUTION_TIME. MariaDB
    // 11.4 reads `/*+ … */` as a plain comment.
    let hinted = "SELECT /*+ MAX_EXECUTION_TIME(60000) */ SLEEP(6)";
    if !mariadb {
        let started = Instant::now();
        let e = restricted_read::execute_unscreened(
            f.login("ds_rr_reader").await,
            hinted,
            caps(200, 4096, 2),
            pending(),
        )
        .await
        .unwrap_err();
        assert_eq!(e.kind, RestrictedReadErrorKind::Timeout, "{e:?}");
        assert!(
            started.elapsed() >= Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
        println!(
            "unscreened, the hint outran the 2 s native limit until the client deadline ({:?})",
            started.elapsed()
        );
    }
    for sql in [
        hinted,
        "SELECT /*+ SET_VAR(max_execution_time = 0) */ SLEEP(6)",
        "SELECT /*+ SET_VAR(sql_select_limit = 100000) */ id FROM rr_probe",
        "SELECT 1 /*!80000 , SLEEP(6) */",
        "SELECT 1 /*M!100000 , SLEEP(6) */",
        "SET STATEMENT max_statement_time = 0 FOR SELECT SLEEP(6)",
    ] {
        let started = Instant::now();
        let e = f.run("ds_rr_reader", sql).await.unwrap_err();
        assert_eq!(e.kind, RestrictedReadErrorKind::Unsupported, "{sql}: {e:?}");
        assert!(started.elapsed() < Duration::from_secs(1), "{sql}");
    }
    println!("optimizer hints, executable comments and SET STATEMENT refused before the server");

    // Another session of the same login runs a statement.
    let victim = tokio::spawn({
        let f = Fixture::load();
        async move {
            restricted_read::execute(
                f.login("ds_rr_reader").await,
                "SELECT SLEEP(4), id FROM rr_probe",
                caps(200, 4096, 10),
                pending(),
            )
            .await
        }
    });
    let find = "SELECT ID FROM information_schema.PROCESSLIST WHERE USER = 'ds_rr_reader' \
                AND ID <> CONNECTION_ID() AND INFO LIKE 'SELECT SLEEP(4)%'";
    let deadline = Instant::now() + Duration::from_secs(3);
    // Unscreened, the same login reads the other session's statement text.
    let id = loop {
        let r = f.raw("ds_rr_reader", find).await.unwrap();
        if let Some(Value::UInt64(id) | Value::Int64(id)) = r.rows.first().map(|r| r[0].clone()) {
            break id;
        }
        assert!(
            Instant::now() < deadline,
            "the other session is not running"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let reports = [
        format!("EXPLAIN FOR CONNECTION {id}"),
        format!("EXPLAIN FORMAT=JSON FOR CONNECTION {id}"),
        format!("DESC FOR CONNECTION {id}"),
        format!("SHOW EXPLAIN FOR {id}"),
        format!("SHOW ANALYZE FORMAT=JSON FOR {id}"),
    ];
    // Unscreened, MariaDB prepares these and reports the other session's plan;
    // MySQL refuses EXPLAIN FOR CONNECTION at native prepare (1295).
    let probe = if mariadb { &reports[3] } else { &reports[0] };
    match restricted_read::execute_unscreened(
        f.login("ds_rr_reader").await,
        probe,
        caps(200, 64 * 1024, 5),
        pending(),
    )
    .await
    {
        Ok(r) => {
            assert!(mariadb, "{r:?}");
            assert!(format!("{:?}", r.rows).contains("rr_probe"), "{r:?}");
            println!("unscreened, `{probe}` disclosed the other session's plan");
        }
        Err(e) => {
            assert!(!mariadb, "{e:?}");
            assert_eq!(e.native_code, Some(1295), "{e:?}");
            println!("unscreened, `{probe}` was refused at native prepare [1295]");
        }
    }
    for sql in &reports {
        let e = f.run("ds_rr_reader", sql).await.unwrap_err();
        assert_eq!(e.kind, RestrictedReadErrorKind::Unsupported, "{sql}: {e:?}");
    }
    let reads = [
        find,
        "SHOW PROCESSLIST",
        "SHOW FULL PROCESSLIST",
        "SELECT INFO FROM information_schema.processlist",
        "SELECT * FROM performance_schema.threads",
        "SELECT * FROM sys.processlist",
        "SHOW ENGINE INNODB STATUS",
        "SHOW BINLOG EVENTS",
        "SHOW RELAYLOG EVENTS",
    ];
    for sql in reads {
        let e = f.run("ds_rr_reader", sql).await.unwrap_err();
        assert_eq!(e.kind, RestrictedReadErrorKind::Unsupported, "{sql}: {e:?}");
        assert!(!e.infrastructure, "{sql}: {e:?}");
    }
    victim.await.unwrap().unwrap();
    println!(
        "EXPLAIN FOR CONNECTION, SHOW EXPLAIN FOR, SHOW ANALYZE FOR, the process list, \
         performance_schema, SHOW ENGINE and binary/relay log events refused before the server"
    );
}

#[tokio::test]
#[ignore = "run crates/mysql/tests/restricted_read_fixture.py"]
async fn approved_privileged_reads_use_native_relation_bindings() {
    let fixture = Fixture::load();
    let caps = RestrictedReadCaps::default();
    let login = "ds_rr_approved";
    let reviewed = restricted_read::inspect(&mut fixture.login(login).await)
        .await
        .unwrap();
    assert!(reviewed.superuser && reviewed.reads_other_sessions);
    let sql = "SELECT a.note, COUNT(*) AS total FROM rr_probe a JOIN rr_probe b ON a.id=b.id WHERE a.id > 2 GROUP BY a.note ORDER BY total DESC LIMIT 1";
    let rows = restricted_read::execute_approved(
        fixture.login(login).await,
        sql,
        caps,
        pending(),
        &reviewed,
    )
    .await
    .unwrap();
    assert_eq!(rows.row_count, 1);
    assert_eq!(rows.rows[0][0], Value::Text("shared".into()));
    let plan = restricted_read::explain_approved(
        fixture.login(login).await,
        sql,
        caps,
        pending(),
        &reviewed,
    )
    .await
    .unwrap();
    assert!(plan.plan_json.contains("query_block"));
    for sql in [
        "SELECT 1 FROM rr_approved_view",
        "SELECT 1 FROM rr_approved_generated",
        "SELECT 1 FROM rr_approved_memory",
        "SELECT * FROM mysql.user",
        "SELECT * FROM sys.processlist",
        "SELECT * FROM performance_schema.threads",
        "SELECT LOAD_FILE('a')",
        "SELECT GET_LOCK('rr_approved_lock', 0)",
        "SELECT rr_stamp()",
        "SELECT * FROM rr_probe FOR UPDATE",
        "SELECT 1 INTO OUTFILE 'rr_approved_denied'",
        "SELECT /*+ SET_VAR(sql_select_limit=1000) */ 1",
    ] {
        let error = restricted_read::execute_approved(
            fixture.login(login).await,
            sql,
            caps,
            pending(),
            &reviewed,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.kind,
            RestrictedReadErrorKind::Unsupported,
            "{sql}: {error:?}"
        );
    }
    assert_eq!(
        fixture.run(login, "SELECT 1").await.unwrap_err().kind,
        RestrictedReadErrorKind::Ineligible
    );
    assert_eq!(
        restricted_read::explain(fixture.login(login).await, "SELECT 1", caps, pending())
            .await
            .unwrap_err()
            .kind,
        RestrictedReadErrorKind::Ineligible
    );
    let mut changed = reviewed.clone();
    changed.write_privileges.clear();
    let error = restricted_read::execute_approved(
        fixture.login(login).await,
        sql,
        caps,
        pending(),
        &changed,
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, RestrictedReadErrorKind::SessionChanged);
    assert!(error.infrastructure);
    let plain = "ds_rr_approved_plain";
    let plain_identity = restricted_read::inspect(&mut fixture.login(plain).await)
        .await
        .unwrap();
    let plain_result = restricted_read::execute_approved(
        fixture.login(plain).await,
        "SELECT UPPER(note) FROM rr_probe WHERE note IS NOT NULL",
        caps,
        pending(),
        &plain_identity,
    )
    .await
    .unwrap();
    assert_eq!(plain_result.rows, [vec![Value::Text("SHARED".into())]]);
}

/// Run by the fixture script after `SET GLOBAL init_connect='SET NAMES gbk'`,
/// which applies to every login without SUPER or CONNECTION_ADMIN.
#[tokio::test]
#[ignore = "run crates/mysql/tests/restricted_read_fixture.py"]
async fn a_forced_client_character_set_cannot_reinterpret_submitted_text() {
    let fixture = Fixture::load();
    let caps = RestrictedReadCaps::default();
    let login = "ds_rr_gbk";
    let reviewed = restricted_read::inspect(&mut fixture.login(login).await)
        .await
        .unwrap();
    assert!(reviewed.superuser && !reviewed.reads_other_sessions);
    // In GBK, the last byte of `中` (E4 B8 AD) and the closing backtick form
    // one character, so the server would read everything up to the next
    // backtick as an alias and run the call the grammar saw as a name.
    let escape = "SELECT 1 AS `中`, ` , LOAD_FILE('/etc/passwd') AS f #`";
    for sql in [escape, "SELECT 1 AS `中`, ` , VERSION() AS f #`"] {
        let result = restricted_read::execute_approved(
            fixture.login(login).await,
            sql,
            caps,
            pending(),
            &reviewed,
        )
        .await;
        let error = result.expect_err(sql);
        // Read as UTF-8 the backticked text is one unknown column name.
        assert_eq!(error.native_code, Some(1054), "{sql}: {error:?}");
        let error = restricted_read::explain_approved(
            fixture.login(login).await,
            sql,
            caps,
            pending(),
            &reviewed,
        )
        .await
        .unwrap_err();
        assert_eq!(error.native_code, Some(1054), "{sql}: {error:?}");
    }
    let named = restricted_read::execute_approved(
        fixture.login(login).await,
        "SELECT note AS `顧客` FROM rr_probe WHERE note = '顧客' OR id = 2",
        caps,
        pending(),
        &reviewed,
    )
    .await
    .unwrap();
    assert_eq!(named.columns[0].name, "顧客");
    assert_eq!(named.rows, [vec![Value::Null]]);
    // The ordinary path runs on the same verified character set.
    let session = fixture
        .run(
            "ds_rr_reader",
            "SELECT @@session.character_set_client, @@session.character_set_connection, @@session.character_set_results",
        )
        .await
        .unwrap();
    assert_eq!(session.rows, [vec![Value::Text("utf8mb4".into()); 3]]);
    println!("forced gbk client character set: submitted text read as utf8mb4");
}

/// Run with the test above. Every connection, not only restricted reads,
/// must read generated SQL the way it was quoted.
#[tokio::test]
#[ignore = "run crates/mysql/tests/restricted_read_fixture.py"]
async fn a_forced_client_character_set_cannot_reinterpret_generated_identifiers() {
    let fixture = Fixture::load();
    let mut conn = fixture.login("ds_rr_gbk").await;
    // Table Data quotes the name as `中`` , (…) s #`. In GBK the last byte of
    // `中` absorbs the first backtick, the second ends the name, and the server
    // would resolve `mysql.user` from inside the name. This login may read
    // every table of the database, so only that name is refused (1142).
    let object = datastratum_mysql::CatalogObject {
        name: "中` , (SELECT 1 FROM mysql.user) s #".into(),
        object_type: "BASE TABLE".into(),
        engine: Some("InnoDB".into()),
    };
    let error = conn.table_page(&object, None).await.unwrap_err();
    // Read as utf8mb4 the whole text is one table name, which does not exist.
    assert_eq!(error.code, Some(1146), "{error:?}");
    println!("forced gbk client character set: generated identifier read as one name");
}
