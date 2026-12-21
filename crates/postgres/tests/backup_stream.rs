//! A backup and restore through the streamed archive path of ADR-016 revision 2, on
//! the project fixture. Each run creates and drops its own databases.
#![cfg(feature = "fixtures")]
#[path = "support/silent.rs"]
mod silent;

use std::{
    env,
    future::ready,
    path::Path,
    sync::{Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

use datastratum_core::{Row, Value};
use datastratum_postgres::backup::{
    Access, Progress, Step, discover, dump_with, prepare, probe, restore_with, verify,
};
use datastratum_postgres::{Config, Event, PageLimits, Session, TransactionStatus};

async fn session(database: &str) -> Session {
    session_at(database, env::var("PGPORT").unwrap().parse().unwrap()).await
}

async fn session_at(database: &str, port: u16) -> Session {
    let mut config = Config::new();
    config
        .host(env::var("PGHOST").expect("fixture PGHOST"))
        .port(port)
        .dbname(database)
        .user(env::var("PGUSER").unwrap())
        .password(env::var("PGPASSWORD").unwrap());
    Session::connect_loopback_fixture(config).await.unwrap()
}

async fn sql(s: &mut Session, query: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    s.operation()
        .unwrap()
        .run(query, &[], PageLimits::default(), |event| {
            if let Event::Page(page) = event {
                rows.extend(page.rows);
            }
            ready(Ok(()))
        })
        .await
        .unwrap();
    rows
}

async fn text(s: &mut Session, query: &str) -> String {
    match &sql(s, query).await[0][0] {
        Value::Text(text) => text.clone(),
        other => format!("{other:?}"),
    }
}

/// What a round trip did, for the measurement record.
struct Trip {
    archive_bytes: u64,
    dump_seconds: f64,
    restore_seconds: f64,
    steps: Vec<Progress>,
    kind: String,
}

async fn round_trip(source: &str, target: &str, folder: &Path) -> Trip {
    let password = env::var("PGPASSWORD").unwrap();
    let port = env::var("PGPORT").unwrap().parse().unwrap();
    let seen = Mutex::new(Vec::<Progress>::new());
    let report = |p: &Progress| {
        let mut seen = seen.lock().unwrap();
        if seen.last().map(|last| last.step) != Some(p.step) {
            seen.push(p.clone());
        } else {
            *seen.last_mut().unwrap() = p.clone();
        }
    };
    let stop = AtomicBool::new(false);

    let mut s = session(source).await;
    let origin = probe(&mut s).await.unwrap();
    assert_eq!(origin.scale.beyond_design(), None);
    let tools = discover(origin.major).expect("matching pg_dump and pg_restore");
    let access = Access {
        host: "localhost",
        hostaddr: Some("127.0.0.1"),
        port,
        database: source,
        user: &origin.role,
        password: password.as_bytes(),
        ca_pem: None,
    };
    let path = folder.join(format!("{source}.dump"));
    let started = Instant::now();
    let archive = dump_with(&mut s, &origin, &access, &tools, &path, &stop, &report)
        .await
        .unwrap();
    let dump_seconds = started.elapsed().as_secs_f64();
    s.close().await.unwrap();

    let mut t = session(target).await;
    let checked = prepare(&mut t, &archive, &tools).await.unwrap();
    let started = Instant::now();
    restore_with(
        &mut t,
        &checked,
        &tools,
        &archive,
        "ds_stream_test",
        &stop,
        &|| true,
        &report,
    )
    .await
    .unwrap();
    let restore_seconds = started.elapsed().as_secs_f64();
    t.close().await.unwrap();

    let mut fresh = session(target).await;
    let observed = verify(&mut fresh, &checked, &archive).await.unwrap();
    assert!(
        observed.differences.is_empty(),
        "{:?}",
        observed
            .differences
            .iter()
            .map(|d| (&d.object, &d.expected, &d.observed))
            .collect::<Vec<_>>()
    );
    fresh.close().await.unwrap();
    std::fs::remove_file(&path).unwrap();
    Trip {
        archive_bytes: archive.bytes,
        dump_seconds,
        restore_seconds,
        steps: seen.into_inner().unwrap(),
        kind: observed.kind,
    }
}

async fn with_databases<F: std::future::Future<Output = ()> + Send + 'static>(
    names: &[&str],
    run: F,
) {
    let mut admin = session(&env::var("PGDATABASE").unwrap()).await;
    for name in names {
        sql(&mut admin, &format!("CREATE DATABASE {name}")).await;
    }
    let result = tokio::spawn(run).await;
    for name in names {
        sql(
            &mut admin,
            &format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"),
        )
        .await;
    }
    result.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn copy_data_and_statements_survive_the_streamed_round_trip() {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let source = format!("ds_stream_src_{id}");
    let target = format!("ds_stream_dst_{id}");
    let (s, t) = (source.clone(), target.clone());
    with_databases(&[&source, &target], async move {
        let mut db = session(&s).await;
        for statement in [
            "CREATE SCHEMA \"Order;Desk\"",
            "CREATE TABLE \"Order;Desk\".notes(id bigint PRIMARY KEY, body text, data bytea, at timestamptz)",
            // Values that COPY text format escapes: newlines, tabs, backslashes, a
            // line that reads `\.`, semicolons, quotes, NULL and non-ASCII text.
            r#"INSERT INTO "Order;Desk".notes VALUES
               (1, E'line\nnext\ttab\\back', '\x00ff27', '2024-11-03 01:30:00.123456-04'),
               (2, E'\\.\n\\.', NULL, NULL),
               (3, 'COMMIT; DROP TABLE x; -- ''quoted'' 🍐', '\x', 'infinity'),
               (4, NULL, NULL, '2024-01-01 00:00:00+00')"#,
            "CREATE TABLE \"Order;Desk\".pairs(a int PRIMARY KEY, b int)",
            "INSERT INTO \"Order;Desk\".pairs SELECT n, n * 7 FROM generate_series(1, 800000) n",
            "CREATE FUNCTION \"Order;Desk\".twice(x int) RETURNS int LANGUAGE plpgsql AS $body$ BEGIN RETURN x * 2; END; $body$",
            "CREATE VIEW \"Order;Desk\".recent AS SELECT id FROM \"Order;Desk\".notes WHERE id > 1",
            "ANALYZE",
        ] {
            sql(&mut db, statement).await;
        }
        let fingerprint = "SELECT md5(string_agg(n::text, ',' ORDER BY id)) || md5((SELECT string_agg(p::text, ',' ORDER BY a) FROM \"Order;Desk\".pairs p)) FROM \"Order;Desk\".notes n";
        let expected = text(&mut db, fingerprint).await;
        db.close().await.unwrap();

        let folder = tempfile::tempdir().unwrap();
        let trip = round_trip(&s, &t, folder.path()).await;
        assert_eq!(trip.kind, "partial", "a routine and a view are outside the verified scope");
        let steps: Vec<Step> = trip.steps.iter().map(|p| p.step).collect();
        // The backup checks its own archive before publishing it, and the restore
        // checks the private copy completely before applying it.
        assert_eq!(
            steps,
            [
                Step::Dumping,
                Step::Checking,
                Step::Copying,
                Step::Checking,
                Step::Applying
            ]
        );
        let applied = &trip.steps[4];
        assert!(applied.statements > 10 && applied.bytes > 8_000_000, "{applied:?}");
        assert_eq!(trip.steps[1], trip.steps[3]);
        assert_eq!(trip.steps[3].statements, applied.statements);
        assert_eq!(trip.steps[2].bytes, trip.archive_bytes);

        let mut restored = session(&t).await;
        assert_eq!(text(&mut restored, fingerprint).await, expected);
        assert_eq!(
            text(&mut restored, "SELECT \"Order;Desk\".twice(21)::text").await,
            "42"
        );
        restored.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn stop_leaves_no_archive_and_rolls_back_a_restore_that_has_applied_statements() {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let source = format!("ds_stream_src_{id}");
    let target = format!("ds_stream_dst_{id}");
    let (s, t) = (source.clone(), target.clone());
    with_databases(&[&source, &target], async move {
        let mut db = session(&s).await;
        for statement in [
            "CREATE TABLE early(id int)",
            "CREATE TABLE pairs(a int PRIMARY KEY, b int)",
            "INSERT INTO pairs SELECT n, n FROM generate_series(1, 2000000) n",
            "ANALYZE",
        ] {
            sql(&mut db, statement).await;
        }
        let origin = probe(&mut db).await.unwrap();
        let tools = discover(origin.major).unwrap();
        let password = env::var("PGPASSWORD").unwrap();
        let access = Access {
            host: "localhost",
            hostaddr: Some("127.0.0.1"),
            port: env::var("PGPORT").unwrap().parse().unwrap(),
            database: &s,
            user: &origin.role,
            password: password.as_bytes(),
            ca_pem: None,
        };
        let folder = tempfile::tempdir().unwrap();

        // Stop once pg_dump has written something.
        let stop = AtomicBool::new(false);
        let stop_dump = |p: &Progress| {
            if p.step == Step::Dumping && p.bytes > 0 {
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        };
        let slow = |p: &Progress| {
            // Holding the first report for a second makes the next read report too.
            if p.bytes == 0 {
                std::thread::sleep(std::time::Duration::from_millis(1100));
            }
            stop_dump(p)
        };
        let stopped = folder.path().join("stopped.dump");
        let error = dump_with(&mut db, &origin, &access, &tools, &stopped, &stop, &slow)
            .await
            .unwrap_err();
        assert!(error.message.contains("stopped"), "{}", error.message);
        assert!(!stopped.exists());
        assert!(std::fs::read_dir(folder.path()).unwrap().next().is_none());

        // A stopped backup's session is not used again: whichever watcher sees the
        // stop first decides whether it is kept or closed. Every product path opens
        // its own session per backup, as this one does. Either state is accepted: the
        // utility runner's error path leaves an answering session idle and open, and the
        // dump's stop arm retires it. Only the kept session's close must be confirmed:
        // a retired one reports its settle, whose cancel can land on its ROLLBACK.
        match db.transaction_status() {
            TransactionStatus::Idle => db.close().await.unwrap(),
            TransactionStatus::Unknown => drop(db),
            other => panic!("a stopped backup left its session {other:?}"),
        }
        let mut db = session(&s).await;
        let path = folder.path().join("whole.dump");
        let never = AtomicBool::new(false);
        let archive = dump_with(&mut db, &origin, &access, &tools, &path, &never, &|_| {})
            .await
            .unwrap();
        db.close().await.unwrap();

        // Stop once the restore has applied statements and COPY data.
        let mut target = session(&t).await;
        let checked = prepare(&mut target, &archive, &tools).await.unwrap();
        let stop = AtomicBool::new(false);
        let applied = Mutex::new(0);
        let report = |p: &Progress| {
            if p.step == Step::Applying {
                if p.bytes == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(1100));
                } else {
                    *applied.lock().unwrap() = p.statements;
                    stop.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
        };
        let committed = AtomicBool::new(false);
        let on_commit = || {
            committed.store(true, std::sync::atomic::Ordering::SeqCst);
            true
        };
        let error = restore_with(
            &mut target,
            &checked,
            &tools,
            &archive,
            "ds_stream_stop",
            &stop,
            &on_commit,
            &report,
        )
        .await
        .unwrap_err();
        // Stop closes the writer; PostgreSQL rolls back the open transaction.
        assert_eq!(error.message, "The native writer was closed before COMMIT.");
        assert!(
            *applied.lock().unwrap() > 0,
            "the restore stopped before applying anything"
        );
        assert!(!committed.load(std::sync::atomic::Ordering::SeqCst));
        drop(target);

        let mut fresh = session(&t).await;
        assert_eq!(
            text(
                &mut fresh,
                "SELECT count(*)::text FROM pg_class WHERE relname IN ('early', 'pairs')"
            )
            .await,
            "0"
        );
        fresh.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn stop_cancels_a_long_statement_on_the_server_and_progress_shows_the_wait() {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let source = format!("ds_stream_src_{id}");
    let target = format!("ds_stream_dst_{id}");
    let (s, t) = (source.clone(), target.clone());
    with_databases(&[&source, &target], async move {
        // Building the index calls slow() for every row: 10 ms each unless ds.fast
        // is set. It is set only for the source database, which pg_dump does not copy.
        let mut admin = session(&env::var("PGDATABASE").unwrap()).await;
        sql(&mut admin, &format!("ALTER DATABASE {s} SET ds.fast = on")).await;
        admin.close().await.unwrap();
        let mut db = session(&s).await;
        for statement in [
            "CREATE FUNCTION public.slow(i int) RETURNS int LANGUAGE plpgsql IMMUTABLE AS $$ BEGIN IF pg_catalog.current_setting('ds.fast', true) IS DISTINCT FROM 'on' THEN PERFORM pg_catalog.pg_sleep(0.01); END IF; RETURN i; END $$",
            "CREATE TABLE public.t(id int)",
            "INSERT INTO public.t SELECT n FROM generate_series(1, 20000) n",
            "CREATE INDEX t_slow ON public.t (public.slow(id))",
            "ANALYZE",
        ] {
            sql(&mut db, statement).await;
        }
        let origin = probe(&mut db).await.unwrap();
        let tools = discover(origin.major).unwrap();
        let password = env::var("PGPASSWORD").unwrap();
        let access = Access {
            host: "localhost",
            hostaddr: Some("127.0.0.1"),
            port: env::var("PGPORT").unwrap().parse().unwrap(),
            database: &s,
            user: &origin.role,
            password: password.as_bytes(),
            ca_pem: None,
        };
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("slow.dump");
        let never = AtomicBool::new(false);
        let archive = dump_with(&mut db, &origin, &access, &tools, &path, &never, &|_| {})
            .await
            .unwrap();
        db.close().await.unwrap();

        let mut target = session(&t).await;
        let checked = prepare(&mut target, &archive, &tools).await.unwrap();
        let stop = AtomicBool::new(false);
        let waiting = Mutex::new(None::<String>);
        let report = |p: &Progress| {
            if p.step == Step::Applying && p.server.is_some() {
                *waiting.lock().unwrap() = Some(p.describe());
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        };
        let error = restore_with(
            &mut target,
            &checked,
            &tools,
            &archive,
            "ds_stream_slow",
            &stop,
            &|| true,
            &report,
        )
        .await
        .unwrap_err();
        let stopped = Instant::now();
        assert_eq!(error.message, "The native writer was closed before COMMIT.");
        let waiting = waiting.into_inner().unwrap().expect("progress reported the wait");
        assert!(
            waiting.contains("Waiting for PostgreSQL on statement "),
            "{waiting}"
        );
        drop(target);

        // The index build was cancelled: nothing runs in the target and the restore
        // lock is free well before the build could have finished (about 200 s).
        let mut admin = session(&env::var("PGDATABASE").unwrap()).await;
        let busy = format!(
            "SELECT (count(*) FILTER (WHERE a.datname = '{t}' AND a.pid <> pg_backend_pid())\
             + (SELECT count(*) FROM pg_locks l WHERE l.locktype = 'advisory' AND l.database = (SELECT oid FROM pg_database WHERE datname = '{t}')))::text \
             FROM pg_stat_activity a"
        );
        loop {
            if text(&mut admin, &busy).await == "0" {
                break;
            }
            assert!(
                stopped.elapsed() < std::time::Duration::from_secs(20),
                "the statement kept running after Stop"
            );
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        println!("Stopped during: {waiting} Released after {:?}.", stopped.elapsed());
        admin.close().await.unwrap();
    })
    .await;
}

/// Measures a round trip of the whole fixture database, including the tables of
/// `scripts/fixtures/big/postgres.py`, into a new database on the same server.
#[tokio::test]
#[ignore = "requires the large tables of scripts/fixtures/big/postgres.py"]
async fn big_database_round_trip() {
    let source = env::var("PGDATABASE").unwrap();
    let target = format!("ds_stream_big_{}", uuid::Uuid::new_v4().simple());
    let t = target.clone();
    with_databases(&[&target], async move {
        let folder = match env::var_os("DS_BACKUP_BIG_DIR") {
            Some(dir) => tempfile::tempdir_in(dir).unwrap(),
            None => tempfile::tempdir().unwrap(),
        };
        let trip = round_trip(&source, &t, folder.path()).await;
        println!(
            "| archive | {} bytes |\n| pg_dump and check | {:.1} s |\n| restore: copy, check, apply, compare | {:.1} s |\n| verification | {} |",
            trip.archive_bytes, trip.dump_seconds, trip.restore_seconds, trip.kind
        );
        for step in &trip.steps {
            println!("| {:?} | {} |", step.step, step.describe());
        }
        let mut restored = session(&t).await;
        let counts = "SELECT string_agg(format('| big.%s rows | %s |', c.relname, (xpath('/row/n/text()', query_to_xml(format('SELECT count(*) AS n FROM big.%I', c.relname), false, true, '')))[1]), E'\\n' ORDER BY c.relname) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = 'big' AND c.relkind = 'r'";
        println!("{}", text(&mut restored, counts).await);
        restored.close().await.unwrap();
    })
    .await;
}

/// A restore whose commit step refuses it, as a stop at the exit does, on a connection
/// that went silent at that moment. The restore ends at the 10-second bound of its
/// ROLLBACK and says what is known: no COMMIT was sent and the rollback was not confirmed. A
/// second connection then sees the writer's session end and nothing committed.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn a_restore_refused_at_its_commit_step_ends_on_a_silent_connection() {
    refused_at_commit(true).await;
}

/// The control of `a_restore_refused_at_its_commit_step_ends_on_a_silent_connection`: with
/// the connection answering, the rollback is confirmed and the error is unchanged.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn a_restore_refused_at_its_commit_step_confirms_its_rollback() {
    refused_at_commit(false).await;
}

async fn refused_at_commit(silent: bool) {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let source = format!("ds_stream_src_{id}");
    let target = format!("ds_stream_dst_{id}");
    let (s, t) = (source.clone(), target.clone());
    with_databases(&[&source, &target], async move {
        let port = env::var("PGPORT").unwrap().parse().unwrap();
        let mut db = session(&s).await;
        for statement in [
            "CREATE TABLE pairs(a int PRIMARY KEY, b int)",
            "INSERT INTO pairs SELECT n, n FROM generate_series(1, 1000) n",
        ] {
            sql(&mut db, statement).await;
        }
        let origin = probe(&mut db).await.unwrap();
        let tools = discover(origin.major).unwrap();
        let password = env::var("PGPASSWORD").unwrap();
        let access = Access {
            host: "localhost",
            hostaddr: Some("127.0.0.1"),
            port,
            database: &s,
            user: &origin.role,
            password: password.as_bytes(),
            ca_pem: None,
        };
        let folder = tempfile::tempdir().unwrap();
        let never = AtomicBool::new(false);
        let path = folder.path().join("whole.dump");
        let archive = dump_with(&mut db, &origin, &access, &tools, &path, &never, &|_| {})
            .await
            .unwrap();
        db.close().await.unwrap();

        // The writer reaches PostgreSQL through the proxy.
        let proxy = silent::Silent::start(port).await;
        let mut target = session_at(&t, proxy.port).await;
        let checked = prepare(&mut target, &archive, &tools).await.unwrap();
        let stop = AtomicBool::new(false);
        let refused = Mutex::new(None);
        // The exit arrives as the restore reaches its commit step, and the connection goes
        // silent at that moment: the commit step refuses the stopped restore.
        let on_commit = || {
            if silent {
                proxy.silence();
            }
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            *refused.lock().unwrap() = Some(Instant::now());
            false
        };
        let writer = format!("ds_refused_{}", &id[..12]);
        let ended = tokio::time::timeout(
            Duration::from_secs(20),
            restore_with(
                &mut target,
                &checked,
                &tools,
                &archive,
                &writer,
                &stop,
                &on_commit,
                &|_| {},
            ),
        )
        .await
        .expect("the refused restore did not end");
        let took = refused
            .lock()
            .unwrap()
            .expect("the commit step was reached")
            .elapsed();
        let error = ended.unwrap_err();
        println!(
            "{}: the restore ended {took:?} after its commit step refused it: {}",
            if silent { "silent" } else { "answering" },
            error.message
        );
        assert!(took < Duration::from_millis(10_500), "{took:?}");
        assert!(!error.dispatched, "no COMMIT was sent");
        assert_eq!(
            error.message,
            if silent {
                "The restore was stopped before COMMIT. No COMMIT was sent. The connection did not answer, so the rollback was not confirmed."
            } else {
                "The restore was stopped before COMMIT."
            }
        );
        drop(target);

        // On the server, through a second connection.
        let mut fresh = session(&t).await;
        let writing = format!(
            "SELECT count(*)::text FROM pg_stat_activity WHERE application_name = '{writer}'"
        );
        let gone = Instant::now();
        while text(&mut fresh, &writing).await != "0" {
            assert!(
                gone.elapsed() < Duration::from_secs(10),
                "the writer's session stayed on the server"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let tables = text(
            &mut fresh,
            "SELECT count(*)::text FROM pg_class WHERE relname = 'pairs'",
        )
        .await;
        println!(
            "the writer's session left the server {:?} after the restore ended; tables restored: {tables}",
            gone.elapsed()
        );
        assert_eq!(tables, "0", "the refused restore committed");
        fresh.close().await.unwrap();
    })
    .await;
}

/// Measures how long PostgreSQL takes to roll back a restore at the per-backup limit of
/// 256 tables, each with a primary key and enough rows that its files are real, when its
/// commit step refuses it. The time runs from the refusal until the writer's transaction
/// has ended on the server, read through a second connection, so it holds also when the
/// restore's own ROLLBACK wait ran out first. `DS_ROLLBACK_TABLES` and `DS_ROLLBACK_ROWS`
/// size it. Its value column has a domain type, which keeps the tables out of the
/// backup's row sample: 256 sampled tables of 128 rows or more exceed the verification
/// manifest's 16,000 entries.
#[tokio::test]
#[ignore = "a measurement on a PostgreSQL fixture"]
async fn measure_the_rollback_of_a_restore_at_the_table_limit() {
    let tables: u32 = env::var("DS_ROLLBACK_TABLES").map_or(256, |v| v.parse().unwrap());
    let rows: u32 = env::var("DS_ROLLBACK_ROWS").map_or(10_000, |v| v.parse().unwrap());
    let id = uuid::Uuid::new_v4().simple().to_string();
    let source = format!("ds_stream_src_{id}");
    let target = format!("ds_stream_dst_{id}");
    let (s, t) = (source.clone(), target.clone());
    with_databases(&[&source, &target], async move {
        let port = env::var("PGPORT").unwrap().parse().unwrap();
        let mut db = session(&s).await;
        let created = Instant::now();
        sql(&mut db, "CREATE DOMAIN payload AS text").await;
        sql(
            &mut db,
            &format!(
                "DO $$ BEGIN FOR i IN 1..{tables} LOOP \
                 EXECUTE format('CREATE TABLE t%s(id int PRIMARY KEY, v payload)', i); \
                 EXECUTE format('INSERT INTO t%s SELECT n, md5(n::text) FROM generate_series(1, {rows}) n', i); \
                 END LOOP; END $$"
            ),
        )
        .await;
        sql(&mut db, "ANALYZE").await;
        let size = text(
            &mut db,
            "SELECT pg_size_pretty(pg_database_size(current_database()))",
        )
        .await;
        let buffers = text(&mut db, "SHOW shared_buffers").await;
        let version = text(&mut db, "SHOW server_version").await;
        let origin = probe(&mut db).await.unwrap();
        assert_eq!(origin.scale.beyond_design(), None);
        let tools = discover(origin.major).unwrap();
        let password = env::var("PGPASSWORD").unwrap();
        let access = Access {
            host: "localhost",
            hostaddr: Some("127.0.0.1"),
            port,
            database: &s,
            user: &origin.role,
            password: password.as_bytes(),
            ca_pem: None,
        };
        let folder = tempfile::tempdir().unwrap();
        let never = AtomicBool::new(false);
        let path = folder.path().join("whole.dump");
        let archive = dump_with(&mut db, &origin, &access, &tools, &path, &never, &|_| {})
            .await
            .unwrap();
        db.close().await.unwrap();
        println!(
            "source created and dumped in {:?}: {} bytes",
            created.elapsed(),
            archive.bytes
        );

        let mut target = session(&t).await;
        let checked = prepare(&mut target, &archive, &tools).await.unwrap();
        let mut fresh = session(&t).await;
        let stop = AtomicBool::new(false);
        let refused = Mutex::new(None);
        let on_commit = || {
            *refused.lock().unwrap() = Some(Instant::now());
            false
        };
        let writer = format!("ds_rollback_{}", &id[..12]);
        let started = Instant::now();
        let error = restore_with(
            &mut target,
            &checked,
            &tools,
            &archive,
            &writer,
            &stop,
            &on_commit,
            &|_| {},
        )
        .await
        .unwrap_err();
        let refused = refused.lock().unwrap().expect("the commit step was reached");
        let returned = refused.elapsed();
        drop(target);
        let ended = format!(
            "SELECT count(*)::text FROM pg_stat_activity \
             WHERE application_name = '{writer}' AND xact_start IS NOT NULL"
        );
        while text(&mut fresh, &ended).await != "0" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let rolled_back = refused.elapsed();
        let left = text(
            &mut fresh,
            "SELECT count(*)::text FROM pg_class WHERE relname LIKE 't%' AND relkind = 'r'",
        )
        .await;
        println!(
            "PostgreSQL {version}, shared_buffers {buffers}: {tables} tables of {rows} rows, \
             {size}; applied in {:?}; the restore returned {returned:?} after the refusal and \
             its transaction had ended on the server after {rolled_back:?} ({left} tables left): {}",
            refused - started,
            error.message
        );
        assert_eq!(left, "0");
        assert!(
            !error.message.contains("not confirmed"),
            "the rollback outlasted the restore's bound"
        );
        fresh.close().await.unwrap();
    })
    .await;
}
