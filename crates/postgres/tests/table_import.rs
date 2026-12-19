//! Exercises the native import adapter on the project-owned PostgreSQL development fixture.
#![cfg(feature = "fixtures")]

use datastratum_core::{ExportFormat, Value};
use datastratum_import::decode;
use datastratum_postgres::Session;
use datastratum_postgres::TransactionStatus;
use datastratum_postgres::table::{
    Table, TableError,
    import::{self, Original, Outcome, Phase, RowState, SourceRow, Target},
};
use std::future::ready;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
#[path = "support/commit_reply.rs"]
mod commit_reply;
#[path = "support/table_fixture.rs"]
mod table_fixture;
use table_fixture::{config, fixture_port, rows, session, with_schema};

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn appends_exact_reviewed_rows_and_distinguishes_all_fresh_session_outcomes() {
    with_schema(|schema| async move {
        let mut tab=session().await;
        let mut job=session().await;
        let table_name=format!(r#"{schema}."Import rows""#);
        rows(&mut tab,&format!("CREATE TABLE {table_name} (tenant text, id bigint, amount numeric(38,18), note text, by_server text NOT NULL DEFAULT 'from server', PRIMARY KEY(tenant,id))")).await;
        let table=Table::describe(&mut tab,&schema,"Import rows").await.unwrap();
        let target=Target::inspect(&mut job,&table).await.unwrap();
        assert_eq!(Target::inspect(&mut tab,&table).await.unwrap().fingerprint(),target.fingerprint());
        let input=decode(ExportFormat::Csv,b"id,tenant,amount,note\n9007199254740993,Z,12345678901234567890.123456789012345678,\n-9223372036854775808,Z,0.1,\"\"").unwrap();
        let mapping=[Some(2),Some(1),Some(3),Some(4)];
        let prepared=target.prepare(&input,&mapping).unwrap();
        assert_eq!(prepared.preview[0][1],Value::Int64("9007199254740993".into()));
        assert_eq!(prepared.preview[0][3],Value::Null);
        assert_eq!(prepared.preview[1][3],Value::Text(String::new()));
        for wrong in [[Some(2),Some(1),Some(1),None],[Some(2),None,None,None]] {
            assert!(target.prepare(&input,&wrong).is_err());
        }
        let repeated=decode(ExportFormat::Csv,b"id,tenant\n01,Z\n1,Z").unwrap();
        assert_eq!(target.prepare(&repeated,&[Some(2),Some(1)]).err().unwrap().row,Some(2));
        let bad=decode(ExportFormat::Json,br#"[{"id":"1","tenant":"a","amount":"0"},{"id":"2","tenant":"a","amount":"0.0000000000000000001"}]"#).unwrap();
        let problem=target.prepare(&bad,&mapping[..3]).err().unwrap();
        assert_eq!((problem.row,problem.field.as_deref()),(Some(2),Some("amount")));
        let original=Original::capture(&mut job).await.unwrap();
        let pending=import::verify(&mut tab,&target,&prepared,&original).await.unwrap();
        assert!(pending.original_active && pending.observations.is_empty());
        let mut phases=vec![];
        let outcome=import::append(&mut job,&target,&prepared,|p|{phases.push(p);ready(true)}).await;
        assert_eq!(outcome,Outcome::Committed);
        assert_eq!(phases.last(),Some(&Phase::Committing));
        job.close().await.unwrap();
        let receipt=import::verify(&mut tab,&target,&prepared,&original).await.unwrap();
        assert_eq!((receipt.matched,receipt.absent,receipt.different),(2,0,0));
        assert_eq!(receipt.observations[0].state,RowState::Matched);
        let defaults=rows(&mut tab,&format!("SELECT DISTINCT by_server FROM {table_name}")).await;
        assert_eq!(defaults, [vec![Value::Text("from server".into())]]);
        rows(&mut tab,&format!("DELETE FROM {table_name} WHERE id < 0")).await;
        rows(&mut tab,&format!("UPDATE {table_name} SET note=''")).await;
        let receipt=import::verify(&mut tab,&target,&prepared,&original).await.unwrap();
        assert_eq!((receipt.matched,receipt.absent,receipt.different),(0,1,1));
        assert_eq!(receipt.observations[0].state,RowState::Different);
        assert_eq!(receipt.observations[1].state,RowState::Absent);
        rows(&mut tab,&format!("DELETE FROM {table_name}")).await;
        assert_eq!(import::verify(&mut tab,&target,&prepared,&original).await.unwrap().absent,2);
    }).await
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn rejects_at_admission_or_rolls_back_the_full_batch_and_retains_row_and_sqlstate() {
    with_schema(|schema| async move {
        let mut tab=session().await;
        let q=format!("{schema}.r");
        rows(&mut tab,&format!("CREATE TABLE {q} (id bigint PRIMARY KEY)")).await;
        let table=Table::describe(&mut tab,&schema,"r").await.unwrap();
        let mut job=session().await;
        let target=Target::inspect(&mut job,&table).await.unwrap();
        let prepared=target.prepare(&decode(ExportFormat::Csv,b"id\n10\n11").unwrap(),&[Some(1)]).unwrap();
        let outcome=import::append(&mut job,&target,&prepared,|_|ready(false)).await;
        assert!(matches!(outcome,Outcome::Rejected(_)));
        for stop in [Phase::Inserting{done:1},Phase::Committing] {
            let outcome=import::append(&mut job,&target,&prepared,|p|ready(p!=stop)).await;
            assert!(matches!(outcome,Outcome::RolledBack(_)),"{outcome:?}");
            assert!(rows(&mut tab,&format!("SELECT id FROM {q}")).await.is_empty());
        }
        rows(&mut tab,&format!("INSERT INTO {q} VALUES (11)")).await;
        let outcome=import::append(&mut job,&target,&prepared,|_|ready(true)).await;
        let Outcome::RolledBack(problem)=outcome else {panic!("{outcome:?}")};
        assert_eq!((problem.row,problem.sqlstate.as_deref()),(Some(2),Some("23505")));
        assert_eq!(rows(&mut tab,&format!("SELECT id FROM {q}")).await,[vec![Value::Int64("11".into())]]);
        rows(&mut tab,&format!("ALTER TABLE {q} ADD COLUMN optional text")).await;
        assert!(matches!(Target::inspect(&mut job,&table).await,Err(TableError::Changed)));
        assert!(matches!(import::append(&mut job,&target,&prepared,|_|ready(true)).await,Outcome::RolledBack(_)));
        rows(&mut tab,&format!("CREATE FUNCTION {schema}.pass() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'")).await;
        rows(&mut tab,&format!("CREATE TRIGGER pass BEFORE INSERT ON {q} FOR EACH ROW EXECUTE FUNCTION {schema}.pass()")).await;
        let current=Table::describe(&mut tab,&schema,"r").await.unwrap();
        assert!(matches!(Target::inspect(&mut job,&current).await,Err(TableError::Unsupported)));
    }).await
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn missing_native_commit_reply_requires_fresh_session_value_comparison() {
    with_schema(|schema| async move {
        let mut tab = session().await;
        rows(
            &mut tab,
            &format!("CREATE TABLE {schema}.r (id bigint PRIMARY KEY, note text)"),
        )
        .await;
        let table = Table::describe(&mut tab, &schema, "r").await.unwrap();
        let target = Target::inspect(&mut tab, &table).await.unwrap();
        let data = target
            .prepare(
                &decode(ExportFormat::Csv, b"id,note\n1,abc\n2,\"\"").unwrap(),
                &[Some(1), Some(2)],
            )
            .unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let proxy = tokio::spawn(commit_reply::drop_commit_reply(listener, fixture_port()));
        let mut job = Session::connect_loopback_fixture(config(port))
            .await
            .unwrap();
        let original = Original::capture(&mut job).await.unwrap();
        let outcome = import::append(&mut job, &target, &data, |_| ready(true)).await;
        assert!(matches!(outcome, Outcome::CommitUnknown(_)), "{outcome:?}");
        proxy.await.unwrap().unwrap();
        let receipt = import::verify(&mut tab, &target, &data, &original)
            .await
            .unwrap();
        assert!(!receipt.original_active);
        assert_eq!(receipt.matched, 2);
    })
    .await
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn cancelling_an_inflight_key_lock_confirms_rollback_of_earlier_rows() {
    with_schema(|schema| async move {
        let mut blocker = session().await;
        let mut job = session().await;
        let q = format!("{schema}.blocked");
        rows(
            &mut blocker,
            &format!("CREATE TABLE {q} (id bigint PRIMARY KEY)"),
        )
        .await;
        let table = Table::describe(&mut blocker, &schema, "blocked")
            .await
            .unwrap();
        let target = Target::inspect(&mut job, &table).await.unwrap();
        let data = target
            .prepare(&decode(ExportFormat::Csv, b"id\n1\n2").unwrap(), &[Some(1)])
            .unwrap();
        rows(&mut blocker, "BEGIN").await;
        rows(&mut blocker, &format!("INSERT INTO {q} VALUES (2)")).await;
        let mut polls = 0;
        let outcome = import::append(&mut job, &target, &data, |phase| {
            if matches!(phase, Phase::Inserting { done: 1 }) {
                polls += 1;
            }
            ready(polls < 2)
        })
        .await;
        assert!(matches!(outcome, Outcome::RolledBack(_)), "{outcome:?}");
        rows(&mut blocker, "ROLLBACK").await;
        assert!(
            rows(&mut blocker, &format!("SELECT id FROM {q}"))
                .await
                .is_empty()
        );
    })
    .await
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn verification_checks_all_rows_and_limits_sampled_keys() {
    with_schema(|schema| async move {
        let mut tab = session().await;
        let mut job = session().await;
        let q = format!("{schema}.many");
        rows(
            &mut tab,
            &format!("CREATE TABLE {q} (id bigint PRIMARY KEY, note text)"),
        )
        .await;
        let table = Table::describe(&mut tab, &schema, "many").await.unwrap();
        let target = Target::inspect(&mut job, &table).await.unwrap();
        let mut csv = String::from("id,note\n");
        for i in 1..=260 {
            csv.push_str(&format!("{i},same\n"));
        }
        let prepared = target
            .prepare(
                &decode(ExportFormat::Csv, csv.as_bytes()).unwrap(),
                &[Some(1), Some(2)],
            )
            .unwrap();
        assert_eq!((prepared.preview.len(), prepared.row_count), (20, 260));
        let original = Original::capture(&mut job).await.unwrap();
        job.close().await.unwrap();
        rows(
            &mut tab,
            &format!("INSERT INTO {q} SELECT i,'same' FROM generate_series(1,259) AS i"),
        )
        .await;
        rows(&mut tab, &format!("UPDATE {q} SET note=NULL WHERE id=258")).await;
        let receipt = import::verify(&mut tab, &target, &prepared, &original)
            .await
            .unwrap();
        assert_eq!(
            (receipt.matched, receipt.absent, receipt.different),
            (258, 1, 1)
        );
        assert_eq!(receipt.observations.len(), 20);
        assert_eq!(receipt.observations[19].key, "20");
    })
    .await
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn column_insert_grant_locks_target_before_writing_only_the_mapped_key() {
    with_schema(|schema| async move {
        let mut owner = session().await;
        let table = format!("{schema}.items");
        let sequence = format!("{schema}.default_counter");
        rows(&mut owner, &format!("CREATE SEQUENCE {sequence}")).await;
        let ddl = format!(
            "CREATE TABLE {table} (id bigint PRIMARY KEY, optional text,
             generated_value bigint DEFAULT nextval('{sequence}'))"
        );
        rows(&mut owner, &ddl).await;
        for grant in [
            format!("GRANT USAGE ON SEQUENCE {sequence} TO ds_writer"),
            format!("GRANT USAGE ON SCHEMA {schema} TO ds_writer"),
            format!("GRANT SELECT, INSERT(id) ON {table} TO ds_writer"),
        ] {
            rows(&mut owner, &grant).await;
        }

        let mut writer = session().await;
        let pid = Original::capture(&mut writer).await.unwrap().pid;
        rows(&mut writer, "SET ROLE ds_writer").await;
        let source = Table::describe(&mut writer, &schema, "items")
            .await
            .unwrap();
        let target = Target::inspect(&mut writer, &source).await.unwrap();
        let data = decode(ExportFormat::Csv, b"id\n17\n").unwrap();
        let prepared = target.prepare(&data, &[Some(1)]).unwrap();

        let probe_sql = format!(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE pid={pid} AND relation='{table}'::regclass
                AND mode='RowExclusiveLock' AND granted),
             NOT EXISTS(SELECT FROM {table}), (SELECT is_called FROM {sequence})"
        );
        let mut started = false;
        let mut checked = false;
        let outcome = import::append(&mut writer, &target, &prepared, |phase| {
            let before_row = started && !checked && phase == (Phase::Inserting { done: 0 });
            started = true;
            checked |= before_row;
            let probe_sql = &probe_sql;
            async move {
                if before_row {
                    let mut probe = session().await;
                    assert_eq!(
                        rows(&mut probe, probe_sql).await,
                        [vec![
                            Value::Bool(true),
                            Value::Bool(true),
                            Value::Bool(false)
                        ]]
                    );
                }
                true
            }
        })
        .await;
        assert_eq!(outcome, Outcome::Committed);
        assert!(checked);
        let contents = format!("SELECT id, optional, generated_value FROM {table}");
        assert_eq!(
            rows(&mut owner, &contents).await,
            [vec![
                Value::Int64("17".into()),
                Value::Null,
                Value::Int64("1".into())
            ]]
        );
    })
    .await;
}

/// Every character COPY escapes reaches the table as the reviewed text, and
/// the fresh-session verification matches every row.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn copy_stores_the_reviewed_text_of_values_it_escapes() {
    with_schema(|schema| async move {
        let mut tab = session().await;
        let mut job = session().await;
        let q = format!("{schema}.escapes");
        rows(
            &mut tab,
            &format!("CREATE TABLE {q} (id bigint PRIMARY KEY, amount numeric(38,18), note text)"),
        )
        .await;
        let table = Table::describe(&mut tab, &schema, "escapes").await.unwrap();
        let target = Target::inspect(&mut job, &table).await.unwrap();
        // The largest field a file may hold, with escaped characters throughout.
        let long = "a\\b\tc\r\nd".repeat(64 * 1024 / 8);
        assert_eq!(long.len(), 64 * 1024);
        let cases: Vec<(&str, Option<String>)> = vec![
            ("\"back\\slash\"", Some("back\\slash".into())),
            ("\"tab\there\"", Some("tab\there".into())),
            ("\"line\nfeed\"", Some("line\nfeed".into())),
            ("\"carriage\rreturn\"", Some("carriage\rreturn".into())),
            ("\"crlf\r\ninside\"", Some("crlf\r\ninside".into())),
            ("\\.", Some("\\.".into())),
            ("\\N", Some("\\N".into())),
            ("\\\\N", Some("\\\\N".into())),
            // An unquoted empty amount (NULL) next to a quoted empty note ("").
            ("\"\"", Some(String::new())),
            ("\"Grüße, 東京, 😀\"", Some("Grüße, 東京, 😀".into())),
            ("\"\\x41\\t\\\\\"", Some("\\x41\\t\\\\".into())),
            // An unquoted empty note is SQL NULL.
            ("", None),
        ];
        let mut csv = String::from("id,amount,note\n");
        for (i, (field, _)) in cases.iter().enumerate() {
            csv.push_str(&format!("{},,{field}\n", i + 1));
        }
        csv.push_str(&format!("{},1.5,\"{long}\"\n", cases.len() + 1));
        let prepared = target
            .prepare(
                &decode(ExportFormat::Csv, csv.as_bytes()).unwrap(),
                &[Some(1), Some(2), Some(3)],
            )
            .unwrap();
        let original = Original::capture(&mut job).await.unwrap();
        let outcome = import::append(&mut job, &target, &prepared, |_| ready(true)).await;
        assert_eq!(outcome, Outcome::Committed);
        job.close().await.unwrap();
        let stored = rows(
            &mut tab,
            &format!("SELECT id::text AS key, amount::text, note::text FROM {q} ORDER BY id"),
        )
        .await;
        let mut wanted = cases
            .iter()
            .enumerate()
            .map(|(i, (_, note))| {
                vec![
                    Value::Text((i + 1).to_string()),
                    Value::Null,
                    note.clone().map_or(Value::Null, Value::Text),
                ]
            })
            .collect::<Vec<_>>();
        wanted.push(vec![
            Value::Text((cases.len() + 1).to_string()),
            Value::Text("1.500000000000000000".into()),
            Value::Text(long),
        ]);
        assert_eq!(stored, wanted);
        let receipt = import::verify(&mut tab, &target, &prepared, &original)
            .await
            .unwrap();
        assert_eq!(
            (receipt.matched, receipt.absent, receipt.different),
            (cases.len() + 1, 0, 0)
        );

        // Only a one-column target can send `\.` alone on a line, which an
        // unescaped COPY would read as the end of data.
        let mut job = session().await;
        let lone = format!("{schema}.lone");
        rows(
            &mut tab,
            &format!("CREATE TABLE {lone} (note text PRIMARY KEY)"),
        )
        .await;
        let table = Table::describe(&mut tab, &schema, "lone").await.unwrap();
        let target = Target::inspect(&mut job, &table).await.unwrap();
        let prepared = target
            .prepare(
                &decode(ExportFormat::Csv, b"note\n\\.\nafter\n").unwrap(),
                &[Some(1)],
            )
            .unwrap();
        let original = Original::capture(&mut job).await.unwrap();
        let outcome = import::append(&mut job, &target, &prepared, |_| ready(true)).await;
        assert_eq!(outcome, Outcome::Committed);
        job.close().await.unwrap();
        let stored = rows(
            &mut tab,
            &format!("SELECT note::text FROM {lone} ORDER BY note COLLATE \"C\""),
        )
        .await;
        assert_eq!(
            stored,
            vec![
                vec![Value::Text("\\.".into())],
                vec![Value::Text("after".into())],
            ]
        );
        let receipt = import::verify(&mut tab, &target, &prepared, &original)
            .await
            .unwrap();
        assert_eq!(
            (receipt.matched, receipt.absent, receipt.different),
            (2, 0, 0)
        );
    })
    .await
}

/// A source that stops delivering rows, as a stalled network share would,
/// still observes Cancel, and the transaction rolls back.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn a_source_that_stops_delivering_rows_can_be_cancelled() {
    with_schema(|schema| async move {
        let mut tab = session().await;
        let mut job = session().await;
        let q = format!("{schema}.stalled");
        rows(
            &mut tab,
            &format!("CREATE TABLE {q} (id bigint PRIMARY KEY)"),
        )
        .await;
        let table = Table::describe(&mut tab, &schema, "stalled").await.unwrap();
        let target = Target::inspect(&mut job, &table).await.unwrap();
        let prepared = target
            .prepare(&decode(ExportFormat::Csv, b"id\n1\n2").unwrap(), &[Some(1)])
            .unwrap();
        let (send, receive) = tokio::sync::mpsc::channel(4);
        send.send(SourceRow::Row(vec![Some("1".into())]))
            .await
            .unwrap();
        // The sender stays open and sends nothing more.
        let started = Instant::now();
        let outcome = import::append_rows(&mut job, &target, &prepared.plan, receive, |_| {
            ready(started.elapsed() < Duration::from_millis(500))
        })
        .await;
        assert!(matches!(outcome, Outcome::RolledBack(_)), "{outcome:?}");
        assert!(started.elapsed() < Duration::from_secs(3));
        drop(send);
        assert_eq!(job.transaction_status(), TransactionStatus::Idle);
        assert!(
            rows(&mut tab, &format!("SELECT id FROM {q}"))
                .await
                .is_empty()
        );
    })
    .await
}

/// A Cancel seen between rows, after data was sent, reaches the server too:
/// PostgreSQL stops storing the rows it already has, here through a slow
/// CHECK constraint, instead of working through them before the queued
/// ROLLBACK. (An import refuses tables with user triggers.)
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn cancel_between_rows_stops_the_rows_already_sent() {
    with_schema(|schema| async move {
        let mut tab = session().await;
        let mut job = session().await;
        let q = format!("{schema}.slow");
        rows(
            &mut tab,
            &format!(
                "CREATE FUNCTION {schema}.slow_ok(bigint) RETURNS boolean LANGUAGE plpgsql IMMUTABLE AS $$ BEGIN PERFORM pg_catalog.pg_sleep(0.005); RETURN true; END $$"
            ),
        )
        .await;
        rows(
            &mut tab,
            &format!("CREATE TABLE {q} (id bigint PRIMARY KEY CHECK ({schema}.slow_ok(id)), pad text)"),
        )
        .await;
        let table = Table::describe(&mut tab, &schema, "slow").await.unwrap();
        let target = Target::inspect(&mut job, &table).await.unwrap();
        let prepared = target
            .prepare(&decode(ExportFormat::Csv, b"id,pad\n1,a").unwrap(), &[Some(1), Some(2)])
            .unwrap();
        // About 1 KiB a row, so a 256 KiB chunk is about 255 rows, which the
        // check stores in about 1.3 s. Cancel comes between two rows after
        // about four chunks were sent, which take about 5 s to store.
        const STOP_AT: usize = 1_100;
        let (send, receive) = tokio::sync::mpsc::channel(64);
        let feeder = tokio::spawn(async move {
            let pad = "p".repeat(1_000);
            for id in 1..=20_000u32 {
                let row = vec![Some(id.to_string()), Some(pad.clone())];
                if send.send(SourceRow::Row(row)).await.is_err() {
                    return;
                }
            }
        });
        let refused = Arc::new(Mutex::new(None::<(usize, Instant)>));
        let at = refused.clone();
        let outcome = import::append_rows(&mut job, &target, &prepared.plan, receive, |phase| {
            let done = match phase {
                Phase::Inserting { done } => done,
                _ => 0,
            };
            let mut at = at.lock().unwrap();
            if at.is_none() && done >= STOP_AT {
                *at = Some((done, Instant::now()));
            }
            ready(at.is_none())
        })
        .await;
        let ended = Instant::now();
        feeder.abort();
        let (done, cancelled_at) = refused.lock().unwrap().expect("the guard refused");
        // Refused at the guard before row STOP_AT, not while a chunk was sent.
        assert_eq!(done, STOP_AT);
        assert!(matches!(outcome, Outcome::RolledBack(_)), "{outcome:?}");
        // Without a server cancel PostgreSQL would first store the rows it
        // already has, about 5 s, and the 3 s rollback would give up.
        let after = ended - cancelled_at;
        assert!(after < Duration::from_millis(1500), "{after:?}");
        assert_eq!(job.transaction_status(), TransactionStatus::Idle);
        assert!(rows(&mut tab, &format!("SELECT id FROM {q}")).await.is_empty());
    })
    .await
}

/// A Cancel while PostgreSQL runs the end of a COPY, here a foreign-key check
/// that waits for a lock on the parent row, reaches the server: the COPY ends
/// at once instead of at its lock timeout, and the append rolls back.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn cancel_during_the_end_of_copy_reaches_the_server() {
    with_schema(|schema| async move {
        let mut tab = session().await;
        let mut job = session().await;
        let mut blocker = session().await;
        let parent = format!("{schema}.parent");
        let child = format!("{schema}.child");
        rows(&mut tab, &format!("CREATE TABLE {parent} (id bigint PRIMARY KEY)")).await;
        rows(&mut tab, &format!("INSERT INTO {parent} VALUES (1)")).await;
        rows(
            &mut tab,
            &format!(
                "CREATE TABLE {child} (id bigint PRIMARY KEY, parent bigint NOT NULL REFERENCES {parent})"
            ),
        )
        .await;
        let table = Table::describe(&mut tab, &schema, "child").await.unwrap();
        let target = Target::inspect(&mut job, &table).await.unwrap();
        let prepared = target
            .prepare(
                &decode(ExportFormat::Csv, b"id,parent\n1,1\n2,1").unwrap(),
                &[Some(1), Some(2)],
            )
            .unwrap();
        // The foreign-key check takes FOR KEY SHARE on the parent row, which
        // waits behind FOR UPDATE until the job's 3 s lock timeout.
        rows(&mut blocker, "BEGIN").await;
        rows(&mut blocker, &format!("SELECT id FROM {parent} WHERE id = 1 FOR UPDATE")).await;
        let waiting = Arc::new(Mutex::new(None::<Instant>));
        let seen = waiting.clone();
        // Only this test's COPY names its schema; other tests run in parallel.
        let copy = format!("COPY %{schema}%");
        let waits = format!(
            "SELECT 1 FROM pg_catalog.pg_stat_activity WHERE wait_event_type = 'Lock' AND query LIKE '{copy}'"
        );
        let active = format!(
            "SELECT 1 FROM pg_catalog.pg_stat_activity WHERE state = 'active' AND query LIKE '{copy}'"
        );
        let watcher = tokio::spawn(async move {
            let mut watch = session().await;
            loop {
                let found = rows(&mut watch, &waits).await;
                if !found.is_empty() {
                    *seen.lock().unwrap() = Some(Instant::now());
                    return watch;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let started = Instant::now();
        let flag = waiting.clone();
        let outcome = import::append(&mut job, &target, &prepared, |_| {
            ready(flag.lock().unwrap().is_none() && started.elapsed() < Duration::from_secs(10))
        })
        .await;
        let ended = Instant::now();
        let mut watch = watcher.await.unwrap();
        let cancelled_at = waiting.lock().unwrap().expect("the COPY waited for the lock");
        assert!(matches!(outcome, Outcome::RolledBack(_)), "{outcome:?}");
        // Without a server cancel the COPY would wait for its 3 s lock timeout
        // before the queued ROLLBACK could run.
        let after = ended - cancelled_at;
        assert!(after < Duration::from_millis(1500), "{after:?}");
        assert!(rows(&mut watch, &active).await.is_empty());
        rows(&mut blocker, "ROLLBACK").await;
        assert!(rows(&mut tab, &format!("SELECT id FROM {child}")).await.is_empty());
    })
    .await
}

/// A table held under ACCESS EXCLUSIVE ends the target inspection and the
/// writer probe of a verification after the 3 s lock wait, with a lock
/// message, and leaves no import statement waiting on the server.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn a_locked_table_ends_inspection_and_verification_in_seconds() {
    with_schema(|schema| async move {
        let mut locker = session().await;
        let mut watcher = session().await;
        let mut job = session().await;
        let mut writer = session().await;
        let q = format!("{schema}.held");
        rows(
            &mut locker,
            &format!("CREATE TABLE {q} (id bigint PRIMARY KEY)"),
        )
        .await;
        let table = Table::describe(&mut job, &schema, "held").await.unwrap();
        let target = Target::inspect(&mut job, &table).await.unwrap();
        let data = target
            .prepare(&decode(ExportFormat::Csv, b"id\n1").unwrap(), &[Some(1)])
            .unwrap();
        let original = Original::capture(&mut writer).await.unwrap();
        rows(&mut locker, "BEGIN").await;
        rows(
            &mut locker,
            &format!("LOCK TABLE {q} IN ACCESS EXCLUSIVE MODE"),
        )
        .await;
        let waiting = format!(
            "SELECT count(*) FROM pg_catalog.pg_locks WHERE NOT granted \
             AND relation = '{q}'::regclass"
        );

        let started = Instant::now();
        let refused = Target::inspect(&mut job, &table).await;
        let took = started.elapsed();
        assert!(
            matches!(&refused, Err(e) if import::lock_refused(e)),
            "{refused:?}"
        );
        assert!(
            took >= Duration::from_millis(2_500) && took < Duration::from_secs(8),
            "the inspection took {took:?}"
        );
        assert_eq!(
            rows(&mut watcher, &waiting).await[0][0],
            Value::Int64("0".into())
        );

        let started = Instant::now();
        let probe = import::verify(&mut job, &target, &data, &original).await;
        let took = started.elapsed();
        let problem = probe.expect_err("the locked probe fails");
        assert_eq!(problem.message, import::LOCKED);
        assert_eq!(problem.sqlstate.as_deref(), Some("55P03"));
        assert!(
            took >= Duration::from_millis(2_500) && took < Duration::from_secs(8),
            "the probe took {took:?}"
        );
        assert_eq!(
            rows(&mut watcher, &waiting).await[0][0],
            Value::Int64("0".into())
        );

        rows(&mut locker, "ROLLBACK").await;
        // Once the lock is gone, the same session inspects the table again.
        assert!(Target::inspect(&mut job, &table).await.is_ok());
    })
    .await
}
