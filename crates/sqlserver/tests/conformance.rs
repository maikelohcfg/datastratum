//! Run only on an explicitly provisioned project-owned SQL Server.
#[path = "conformance/attention_fixture.rs"]
mod attention_fixture;
#[path = "conformance/diagram_schema_fixture.rs"]
mod diagram_schema_fixture;
#[path = "conformance/grid_fixture.rs"]
mod grid_fixture;
#[path = "conformance/movement_guards_fixture.rs"]
mod movement_guards_fixture;

use datastratum_core::Value;
use datastratum_sqlserver::{Batch, Connect, Kind, Limits, Session, Transaction};
use std::{env, fs, path::PathBuf};
use tokio::sync::watch;

fn file_from_env(key: &str, limit: u64) -> Vec<u8> {
    let path = PathBuf::from(env::var_os(key).expect(key));
    assert!(fs::metadata(&path).unwrap().len() <= limit);
    fs::read(path).unwrap()
}
fn fixture() -> Connect {
    assert_eq!(env::var("DS_SQLSERVER_FIXTURE").as_deref(), Ok("1"));
    let user = env::var("DS_SQLSERVER_FIXTURE_USER").unwrap_or_else(|_| "sa".into());
    let password =
        String::from_utf8(file_from_env("DS_SQLSERVER_FIXTURE_PASSWORD_FILE", 4096)).unwrap();
    Connect {
        host: "localhost".into(),
        port: env::var("DS_SQLSERVER_FIXTURE_PORT")
            .unwrap_or_else(|_| "11433".into())
            .parse()
            .unwrap(),
        database: "datastratum_driver_fixture".into(),
        user,
        password: password.trim_end_matches(['\r', '\n']).to_owned(),
        ca_pem: Some(file_from_env("DS_SQLSERVER_FIXTURE_CA_FILE", 256 * 1024)),
    }
}
/// The runner's disposable login that owns the fixture database, and so is its `dbo`:
/// only for cases whose setup creates schemas, functions, security policies or users,
/// which the limited login cannot. Their checks of limited rights use users they create.
fn owner_fixture() -> Connect {
    let mut input = fixture();
    input.user = env::var("DS_SQLSERVER_FIXTURE_OWNER_USER")
        .expect("DS_SQLSERVER_FIXTURE_OWNER_USER names the runner's owner login");
    input
}
/// One of the runner's two guard logins, named by `user` with its own password file named
/// by `password`. They have no server role and no database user until a case maps them,
/// so its checks of limited rights run on real connections, not under `EXECUTE AS`,
/// which the driver refuses by retiring a connection whose identity changes.
fn guard_fixture(user: &str, password: &str) -> Connect {
    let mut input = fixture();
    input.user = env::var(user).unwrap_or_else(|_| panic!("{user} names a runner guard login"));
    input.password = String::from_utf8(file_from_env(password, 4096))
        .unwrap()
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    input
}
fn read_fixture() -> Option<Connect> {
    let user = env::var("DS_SQLSERVER_FIXTURE_READONLY_USER").ok()?;
    let mut input = fixture();
    input.user = user;
    Some(input)
}
async fn run(session: &mut Session, sql: &str) -> Batch {
    let (_sender, rx) = watch::channel(false);
    session.execute(sql, Limits::default(), rx).await.unwrap()
}

/// For a failing case's message only: `sql` from a fresh connection of the runner's
/// login, with a lock wait of at most 3 seconds, so a blocked catalog read reports error
/// 1222 instead of hanging. Returns the rows or the error, and the time it took.
async fn probe(sql: &str) -> String {
    let started = std::time::Instant::now();
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut session = Session::connect(fixture()).await?;
        let (_sender, rx) = watch::channel(false);
        let batch = session
            .execute(
                &format!("SET LOCK_TIMEOUT 3000; {sql}"),
                Limits::default(),
                rx,
            )
            .await;
        let _ = session.close().await;
        batch.map(|batch| {
            batch
                .sets
                .into_iter()
                .map(|set| set.rows)
                .collect::<Vec<_>>()
        })
    })
    .await;
    format!("{answer:?} after {:?}", started.elapsed())
}

#[path = "conformance/diagram_fixture.rs"]
mod diagram_fixture;

#[tokio::test]
#[ignore = "requires the project-owned SQL Server fixture"]
async fn sqlserver_saved_transport_reports_native_negotiation() {
    let mut tls = Session::connect_saved(fixture(), None, true).await.unwrap();
    assert!(tls.encrypted());
    let page = tls.discover_databases(None, 40).await.unwrap();
    assert!(page.iter().any(|name| name == "datastratum_driver_fixture"));
    tls.ping().await.unwrap();
    let version = tls.identity().version.clone();
    tls.close().await.unwrap();
    if env::var("DS_SQLSERVER_FIXTURE_EXPECT_PLAIN").as_deref() == Ok("1") {
        let mut input = fixture();
        input.ca_pem = None;
        let mut plain = Session::connect_saved(input, None, false).await.unwrap();
        assert!(!plain.encrypted());
        assert_eq!(plain.identity().version, version);
        assert!(
            plain
                .discover_databases(None, 40)
                .await
                .unwrap()
                .iter()
                .any(|name| name == "datastratum_driver_fixture")
        );
        plain.close().await.unwrap();
    }
    println!(
        "SQL Server {version}, {} {}",
        env::consts::OS,
        env::consts::ARCH
    );
}

#[tokio::test]
#[ignore = "requires a project-owned TLS SQL Server on a supported x64 host"]
async fn verified_tls_native_tsql_catalog_transactions_errors_and_attention() {
    let mut unknown_ca = fixture();
    unknown_ca.ca_pem = None;
    assert!(
        Session::connect(unknown_ca).await.is_err(),
        "the local fixture needs a private CA absent from system trust"
    );
    let mut other_host = fixture();
    other_host.host = "127.0.0.1".into();
    assert!(
        Session::connect(other_host).await.is_err(),
        "the fixture certificate must have only the localhost DNS identity"
    );
    let mut session = Session::connect(fixture()).await.unwrap();
    let id = session.identity().clone();
    assert_eq!(id.database, "datastratum_driver_fixture");
    let expected_major = env::var("DS_SQLSERVER_FIXTURE_MAJOR")
        .expect("set to 16 for SQL Server 2022 or 17 for 2025");
    assert!(matches!(expected_major.as_str(), "16" | "17"));
    assert_eq!(id.version.split('.').next(), Some(expected_major.as_str()));
    eprintln!(
        "SQL Server {} {}, {} {}",
        id.version,
        id.edition,
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let result=run(&mut session,"SELECT CONVERT(decimal(38,4),'-9007199254740993.0100'),CONVERT(datetimeoffset(7),'2020-03-01T00:02:03.1234567+05:30'),CONVERT(varbinary(5),0x00ff),CONVERT(nvarchar(2),NULL),N''; SELECT CONVERT(bigint,9223372036854775807);\nGO\nSELECT N'Unicode λ';").await;
    assert_eq!(result.completed_batches, 2);
    assert_eq!(result.sets.len(), 3);
    assert_eq!(result.sets[2].batch_index, 1);
    assert_eq!(
        result.sets[0].rows[0],
        vec![
            Value::Decimal("-9007199254740993.0100".into()),
            Value::Temporal("2020-03-01T00:02:03.1234567+05:30".into()),
            Value::Bytes(vec![0, 255]),
            Value::Null,
            Value::Text("".into())
        ]
    );
    assert_eq!(
        result.sets[1].rows[0],
        vec![Value::Int64(i64::MAX.to_string())]
    );
    assert_eq!(
        result.sets[2].rows[0],
        vec![Value::Text("Unicode λ".into())]
    );
    let (_sender, rx) = watch::channel(false);
    let budget = session
        .execute(
            "SELECT v FROM (VALUES(1),(2),(3)) s(v) ORDER BY v; SELECT 4;",
            Limits {
                rows: 2,
                bytes: 2000,
            },
            rx.clone(),
        )
        .await
        .unwrap();
    assert_eq!(budget.sets[0].rows.len(), 2);
    assert!(budget.sets[0].truncated && budget.sets[1].truncated);
    let name = format!("ds_driver_probe_{}'λ", id.spid);
    let next = format!("{name}_next");
    // Transactional DDL rolls back if an assertion unwinds or the process dies.
    assert_eq!(
        run(&mut session, "BEGIN TRANSACTION;").await.transaction,
        Transaction { depth: 1, state: 1 }
    );
    run(
        &mut session,
        &format!(
            "CREATE TABLE dbo.[{name}](id bigint NOT NULL PRIMARY KEY, exact decimal(38,4) NULL);
             CREATE TABLE dbo.[{next}](parent_id bigint NOT NULL REFERENCES dbo.[{name}](id));"
        ),
    )
    .await;
    let mut after = 0;
    let obj = loop {
        let page = session.objects(after, 100).await.unwrap();
        if let Some(obj) = page
            .items
            .into_iter()
            .find(|o| o.name == name && o.schema == "dbo")
        {
            break obj;
        }
        after = page.after.expect("created fixture table must be visible");
    };
    let defs = session.columns(obj.id).await.unwrap();
    assert_eq!(defs.len(), 2);
    assert_eq!(
        (
            &defs[1].native_type,
            defs[1].precision,
            defs[1].scale,
            defs[1].nullable
        ),
        (&"decimal".to_owned(), 38, 4, true)
    );
    let exact = session
        .ai_catalog_objects("dbo", Some(&name), "", None, 1)
        .await
        .unwrap();
    assert_eq!(exact[0].id, obj.id);
    assert_eq!(exact[0].kind, "table");
    assert!(
        session
            .ai_catalog_objects("dbo", Some(&name.to_uppercase()), "", None, 1)
            .await
            .unwrap()
            .is_empty()
    );
    let search = session
        .ai_catalog_objects("dbo", None, &name, None, 2)
        .await
        .unwrap();
    assert_eq!(
        search
            .iter()
            .map(|item| item.name.as_str())
            .collect::<Vec<_>>(),
        [name.as_str(), next.as_str()]
    );
    let after = session
        .ai_catalog_objects("dbo", None, "", Some(&name), 1)
        .await
        .unwrap();
    assert_eq!(after[0].name, next);
    let indexes = session.ai_catalog_indexes(obj.id).await.unwrap();
    assert_eq!(indexes.len(), 1);
    assert_eq!(indexes[0]["column"], "id");
    assert_eq!(indexes[0]["position"], 1);
    assert_eq!(indexes[0]["primary"], true);
    let relationships = session.ai_catalog_relationships(obj.id).await.unwrap();
    assert_eq!(relationships.len(), 1);
    assert_eq!(relationships[0]["from"]["name"], next);
    assert_eq!(relationships[0]["to"]["name"], name);
    assert_eq!(relationships[0]["position"], 1);
    assert_eq!(
        run(&mut session, "ROLLBACK TRANSACTION;").await.transaction,
        Transaction { depth: 0, state: 0 }
    );
    let err = session
        .execute(
            "SELECT * FROM dbo.ds_reserved_missing_conformance_table;",
            Limits::default(),
            rx.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, Kind::Server);
    assert_eq!(err.number, Some(208));
    assert!(err.severity.is_some() && err.state.is_some() && err.line.is_some());
    assert_eq!(err.transaction, Some(Transaction { depth: 0, state: 0 }));
    attention_fixture::verify_reuse(&mut session).await;
    if env::var("DS_SQLSERVER_FIXTURE_EXPECT_PLAIN").as_deref() == Ok("1") {
        let mut input = fixture();
        input.ca_pem = None;
        let mut plain = Session::connect_saved(input, None, false).await.unwrap();
        assert!(!plain.encrypted());
        attention_fixture::verify_reuse(&mut plain).await;
    }
    // A context-changing batch retires its tab; it cannot silently retarget the next command.
    let err = session
        .execute(
            "USE master;\nGO\nTHROW 51000, 'A retargeted batch must never run', 1;",
            Limits::default(),
            rx,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, Kind::TargetChanged);
    assert_eq!(err.completed_batches, 1);
    assert!(err.connection_retired && err.may_have_effects);
}

#[tokio::test]
#[ignore = "requires a project-owned TLS SQL Server on a supported x64 host"]
async fn editor_retention_and_explicit_export_preserve_batch_and_transaction() {
    use datastratum_sqlserver::ExportItem;
    use std::collections::BTreeSet;
    const COUNT: usize = 52_025;
    const BATCH: &str = "UPDATE #ds_export
        SET amount = amount + 1
        OUTPUT inserted.id, inserted.amount, inserted.payload, @@SPID AS spid;
        SELECT COUNT(*) AS remaining FROM #ds_export;";
    let mut session = Session::connect(fixture()).await.unwrap();
    eprintln!(
        "SQL Server {} {}, {} {}",
        session.identity().version,
        session.identity().edition,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let spid = Value::Int64(session.identity().spid.to_string());
    let (_sender, cancel) = watch::channel(false);
    run(
        &mut session,
        "CREATE TABLE #ds_export(id int NOT NULL PRIMARY KEY, amount decimal(38,4) NOT NULL,
            payload nvarchar(256) NOT NULL);
         WITH digits(n) AS (SELECT n FROM (VALUES(0),(1),(2),(3),(4),(5),(6),(7),(8),(9)) d(n))
         INSERT #ds_export SELECT TOP (52025) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS row_id,
            CONVERT(decimal(38,4), '9007199254740993.0100'), REPLICATE(N'λ', 256)
         FROM digits a CROSS JOIN digits b CROSS JOIN digits c CROSS JOIN digits d CROSS JOIN digits e ORDER BY row_id;
         BEGIN TRANSACTION;",
    )
    .await;
    let retained = session
        .execute_retained(
            "SELECT id, amount, payload FROM #ds_export ORDER BY id;",
            cancel.clone(),
        )
        .await
        .unwrap();
    let set = &retained.sets[0];
    assert!(!set.limited());
    assert_eq!(set.len(), COUNT);
    let page = set.page(2, 1_000).unwrap();
    assert_eq!(page.first_row, "2001");
    assert_eq!(page.page.rows.len(), 1_000);
    assert_eq!(
        &page.page.rows[0][..2],
        &[
            Value::Int64("2001".into()),
            Value::Decimal("9007199254740993.0100".into())
        ]
    );

    let mut identifiers = BTreeSet::new();
    let mut schemas = 0;
    let payload = Value::Text("λ".repeat(256));
    let exported = session
        .execute_export(BATCH, cancel.clone(), |item| {
            match item {
                ExportItem::Columns(columns) => {
                    schemas += 1;
                    assert_eq!(
                        columns
                            .iter()
                            .map(|column| column.name.as_str())
                            .collect::<Vec<_>>(),
                        ["id", "amount", "payload", "spid"]
                    );
                }
                ExportItem::Row(row) => {
                    let Value::Int64(id) = &row[0] else {
                        panic!("expected integer identity")
                    };
                    assert!(identifiers.insert(id.parse::<usize>().unwrap()));
                    assert_eq!(
                        &row[1..],
                        &[
                            Value::Decimal("9007199254740994.0100".into()),
                            payload.clone(),
                            spid.clone()
                        ]
                    );
                }
            }
            std::future::ready(())
        })
        .await
        .unwrap();
    assert_eq!(schemas, 1);
    assert_eq!(
        identifiers.into_iter().collect::<Vec<_>>(),
        (1..=COUNT).collect::<Vec<_>>()
    );
    assert_eq!(exported.completed_batches, 1);
    assert_eq!(exported.transaction, Transaction { depth: 1, state: 1 });
    assert!(!exported.sets[0].limited());
    assert_eq!(
        exported.sets[1].page(0, 50).unwrap().page.rows,
        [vec![Value::Int64(COUNT.to_string())]]
    );

    let invalid = session
        .execute_export(
            "SELECT 1;\nGO 2",
            cancel.clone(),
            |_| std::future::ready(()),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(invalid.kind, Kind::Invalid);
    assert!(!invalid.may_have_effects);
    let mut emitted = 0;
    let failed = session
        .execute_export(
            "SELECT 1 AS first_result; THROW 51000, 'fixture rejection', 1;",
            cancel,
            |item| {
                if matches!(item, ExportItem::Row(_)) {
                    emitted += 1;
                }
                std::future::ready(())
            },
        )
        .await
        .err()
        .unwrap();
    assert_eq!(failed.number, Some(51000));
    assert!(failed.may_have_effects);
    assert_eq!(emitted, 1);
    let current = run(
        &mut session,
        "ROLLBACK TRANSACTION; SELECT TOP (1) amount FROM #ds_export;",
    )
    .await;
    assert_eq!(current.transaction, Transaction { depth: 0, state: 0 });
    assert_eq!(
        current.sets[0].rows[0],
        [Value::Decimal("9007199254740993.0100".into())]
    );
}
