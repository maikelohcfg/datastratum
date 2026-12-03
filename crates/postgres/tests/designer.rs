#![cfg(feature = "fixtures")]
#[path = "support/commit_reply.rs"]
mod commit_reply;
use datastratum_core::{
    DesignerColumnDraft, DesignerDefault, DesignerDraft, DesignerIdentity, DesignerKey,
    DesignerTableDraft, DesignerType, MigrationVerification as V, Value,
};
use datastratum_postgres::{
    Config, Event, PageLimits, Session,
    designer::*,
    migration::{Failure, Outcome},
};
use std::future::ready;
use std::{env, fs, path::PathBuf, time::Duration};
use tokio::net::TcpListener;
struct Fixture {
    port: u16,
    pw: Vec<u8>,
    ca: Vec<u8>,
}
impl Fixture {
    fn from_env() -> Self {
        let root = PathBuf::from(env::var_os("DS_DESIGNER_ROOT").unwrap());
        Self {
            port: env::var("DS_DESIGNER_PORT").unwrap().parse().unwrap(),
            pw: fs::read(root.join("secret")).unwrap(),
            ca: fs::read(root.join("ca.crt")).unwrap(),
        }
    }
    fn config(&self, port: u16, user: &str) -> Config {
        let mut c = Config::new();
        c.host("localhost")
            .hostaddr("127.0.0.1".parse().unwrap())
            .port(port)
            .user(user)
            .dbname("fixture_db")
            .password(&self.pw);
        c
    }
    async fn login(&self, user: &str) -> Session {
        Session::connect(self.config(self.port, user), Some(&self.ca))
            .await
            .unwrap()
    }
    async fn owner(&self) -> Session {
        self.login("ds_designer").await
    }
}
async fn sql(s: &mut Session, text: &str) {
    s.operation()
        .unwrap()
        .run(text, &[], PageLimits::default(), |_| {
            std::future::ready(Ok(()))
        })
        .await
        .unwrap();
}
fn draft(name: &str, key: Option<&str>) -> DesignerDraft {
    DesignerDraft::add_column(name, DesignerType::Text, key)
}
async fn proof(s: &mut Session, p: &Plan, hash: Option<&str>) -> V {
    for _ in 0..30 {
        let proof = verify(s, p, hash).await.unwrap();
        if proof.verification != V::WriterActive {
            return proof.verification;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("The original writer stayed active")
}
#[tokio::test]
#[ignore = "Run crates/postgres/tests/designer_fixture.py for an isolated PostgreSQL server."]
async fn verified_addition_and_transaction_failures() {
    let root = PathBuf::from(env::var_os("DS_DESIGNER_ROOT").unwrap());
    let f = Fixture::from_env();
    let schema = "dispatch";
    let table = "Shipment Items";
    let mut reader = f.login("ds_reader").await;
    let mut owner = f.owner().await;
    let read_base = capture(&mut reader, schema, table).await.unwrap();
    assert!(!read_base.can_alter);
    let private_relation = capture(&mut reader, schema, "visible_parent")
        .await
        .unwrap_err();
    assert_eq!(private_relation.kind, Failure::Denied);
    assert!(!private_relation.message.contains("restricted"));
    let d = draft("Ref \"B\"", Some("Ref key"));
    assert_eq!(
        prepare(&mut reader, &read_base, &d).await.unwrap_err().kind,
        Failure::Denied
    );
    let base = capture(&mut owner, schema, table).await.unwrap();
    assert!(base.can_alter);
    assert!(
        base.cluster.is_none(),
        "ordinary role should not require pg_control_system"
    );
    assert!(
        base.definitions
            .iter()
            .any(|x| x.name == "quantity_positive" && x.definition.contains("CHECK"))
    );
    assert!(
        base.definitions
            .iter()
            .any(|x| x.name == "line_total" && x.definition.contains("GENERATED"))
    );
    assert!(
        base.definitions
            .iter()
            .any(|x| x.name == "item_price_lookup"
                && x.definition.contains("INCLUDE")
                && x.definition.contains("WHERE"))
    );
    assert!(
        base.definitions
            .iter()
            .any(|x| x.definition == "Synthetic shipment fixture")
    );
    let sqls = preview(&base, &d).unwrap();
    assert_eq!(
        sqls[0],
        "ALTER TABLE ONLY \"dispatch\".\"Shipment Items\"\n  ADD COLUMN \"Ref \"\"B\"\"\" text;"
    );
    assert!(preview(&base, &draft("quantity", None)).is_err());
    assert!(preview(&base, &draft(&"€".repeat(22), None)).is_err());
    assert!(preview(&base, &draft("new", Some("quantity_positive"))).is_err());
    assert!(
        prepare(&mut owner, &base, &draft("new", Some("occupied key")))
            .await
            .is_err()
    );
    assert_eq!(
        capture(&mut owner, schema, "parents")
            .await
            .unwrap_err()
            .kind,
        Failure::Denied
    );
    assert_eq!(
        capture(&mut owner, schema, "large note")
            .await
            .unwrap_err()
            .kind,
        Failure::Limit
    );
    let mut writer = f.owner().await;
    let p = prepare(&mut writer, &base, &d).await.unwrap();
    assert_eq!(
        verify(&mut owner, &p, None).await.unwrap().verification,
        V::WriterActive
    );
    let status = apply(&mut writer, &p, |_| ready(false)).await;
    assert!(matches!(status, Outcome::RolledBack(_)), "{status:?}");
    assert_eq!(proof(&mut owner, &p, None).await, V::Baseline);
    // First DDL succeeds; denying the second send must roll back the first addition as well.
    let mut writer = f.owner().await;
    let p = prepare(&mut writer, &base, &d).await.unwrap();
    let mut called = 0;
    let status = apply(&mut writer, &p, |_| {
        called += 1;
        ready(called == 1)
    })
    .await;
    assert!(matches!(status, Outcome::RolledBack(_)) && called == 2);
    assert_eq!(proof(&mut owner, &p, None).await, V::Baseline);
    let mut writer = f.owner().await;
    let p = prepare(&mut writer, &base, &d).await.unwrap();
    sql(&mut owner, "BEGIN").await;
    sql(
        &mut owner,
        r#"LOCK TABLE ONLY dispatch."Shipment Items" IN ACCESS SHARE MODE"#,
    )
    .await;
    let status = apply(&mut writer, &p, |_| ready(true)).await;
    assert!(
        matches!(&status,Outcome::RolledBack(e) if e.sqlstate.as_deref()==Some("55P03")),
        "{status:?}"
    );
    sql(&mut owner, "ROLLBACK").await;
    assert_eq!(proof(&mut owner, &p, None).await, V::Baseline);
    let mut writer = f.owner().await;
    let p = prepare(&mut writer, &base, &d).await.unwrap();
    sql(
        &mut owner,
        r#"COMMENT ON COLUMN dispatch."Shipment Items".line_total IS 'changed'"#,
    )
    .await;
    assert!(
        matches!(apply(&mut writer,&p,|_|ready(true)).await, Outcome::RolledBack(e) if e.kind==Failure::Stale)
    );
    assert_eq!(proof(&mut owner, &p, None).await, V::Different);
    sql(
        &mut owner,
        r#"COMMENT ON COLUMN dispatch."Shipment Items".line_total IS NULL"#,
    )
    .await;
    let mut writer = f.owner().await;
    let p = prepare(&mut writer, &base, &d).await.unwrap();
    let mut digest = None;
    let status = apply(&mut writer, &p, |h| {
        if let Some(h) = h {
            digest = Some(h);
        }
        ready(true)
    })
    .await;
    assert_eq!(status, Outcome::Committed);
    assert_eq!(proof(&mut owner, &p, digest.as_deref()).await, V::Expected);
    assert!(verify(&mut reader, &p, digest.as_deref()).await.is_err());
    sql(&mut owner,r#"ALTER TABLE ONLY dispatch."Shipment Items" ALTER COLUMN "Ref ""B""" SET DEFAULT 'later'"#).await;
    assert_eq!(proof(&mut owner, &p, digest.as_deref()).await, V::Different);
    // A change committed while LOCK is waiting must invalidate the original decision.
    let current = capture(&mut owner, schema, table).await.unwrap();
    let mut writer = f.owner().await;
    let pending = prepare(&mut writer, &current, &draft("must stay absent", None))
        .await
        .unwrap();
    sql(&mut owner, "BEGIN").await;
    sql(
        &mut owner,
        r#"COMMENT ON TABLE dispatch."Shipment Items" IS 'changed while waiting'"#,
    )
    .await;
    let (outcome, ()) = tokio::join!(apply(&mut writer, &pending, |_| ready(true)), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        sql(&mut owner, "COMMIT").await;
    });
    assert!(
        matches!(&outcome,Outcome::RolledBack(e) if e.kind==Failure::Stale),
        "{outcome:?}"
    );
    let fresh = capture(&mut owner, schema, table).await.unwrap();
    assert!(fresh.columns.iter().all(|v| v.name != "must stay absent"));
    let swap = capture(&mut owner, schema, "swap").await.unwrap();
    let mut writer = f.owner().await;
    let p = prepare(&mut writer, &swap, &draft("x", None))
        .await
        .unwrap();
    sql(&mut owner, "ALTER TABLE dispatch.swap RENAME TO swap_old").await;
    sql(&mut owner, "CREATE TABLE dispatch.swap (id int)").await;
    let replacement = capture(&mut owner, schema, "swap").await.unwrap();
    assert!(swap.different_object(&replacement));
    assert!(!swap.same_verification_target(&replacement));
    assert!(
        matches!(apply(&mut writer,&p,|_|ready(true)).await,Outcome::RolledBack(e) if e.kind==Failure::Stale)
    );
    assert_eq!(
        verify(&mut owner, &p, None).await.unwrap_err().kind,
        Failure::Stale
    );
    // Drop the PostgreSQL CommandComplete COMMIT record, then verify with trusted TLS.
    let loss = capture(&mut owner, schema, "loss").await.unwrap();
    let mut one = draft("count", None);
    one.data_type = DesignerType::Bigint;
    let (p, digest) = lost_receipt(&f, &loss, &one).await;
    assert_eq!(proof(&mut owner, &p, Some(&digest)).await, V::Expected);
    fs::write(
        root.join("restricted-receipt.json"),
        serde_json::to_vec(&p).unwrap(),
    )
    .unwrap();
}

fn column(
    name: &str,
    data_type: DesignerType,
    nullable: bool,
    default: Option<DesignerDefault>,
) -> DesignerColumnDraft {
    DesignerColumnDraft {
        name: name.into(),
        data_type,
        length: None,
        precision: None,
        scale: None,
        nullable,
        default,
        identity: None,
    }
}
fn creation(table: DesignerTableDraft) -> DesignerDraft {
    DesignerDraft {
        create: Some(table),
        ..DesignerDraft::add_column("", DesignerType::Text, None)
    }
}
fn literal(value: &str) -> Option<DesignerDefault> {
    Some(DesignerDefault::Literal(value.into()))
}
/// One column of every supported type, with a composite primary key and a unique key.
fn every_type() -> DesignerTableDraft {
    use DesignerType as T;
    let mut id = column("id", T::Bigint, false, None);
    id.identity = Some(DesignerIdentity::Always);
    let mut amount = column("amount", T::Numeric, false, literal("-12.50"));
    amount.precision = Some(12);
    amount.scale = Some(2);
    let mut label = column("Label \"x\"", T::Varchar, false, literal("it's \\ new"));
    label.length = Some(80);
    let mut code = column("code", T::Char, true, None);
    code.length = Some(3);
    DesignerTableDraft {
        columns: vec![
            id,
            column("small", T::Smallint, true, literal("-7")),
            column("whole", T::Integer, false, literal("42")),
            amount,
            column("ratio", T::Real, true, literal("1.5")),
            column("precise", T::DoublePrecision, true, literal("2.5e3")),
            column("flag", T::Boolean, false, literal("true")),
            column("note", T::Text, true, Some(DesignerDefault::Null)),
            label,
            code,
            column("day", T::Date, true, Some(DesignerDefault::CurrentDate)),
            column("at", T::Time, true, literal("09:30:00")),
            column(
                "seen",
                T::Timestamp,
                true,
                literal("2026-12-03 09:30:00.25"),
            ),
            column("created", T::Timestamptz, false, Some(DesignerDefault::Now)),
            column("token", T::Uuid, false, Some(DesignerDefault::RandomUuid)),
            column("raw", T::Json, true, literal("{\"a\":\"it's\"}")),
            column("doc", T::Jsonb, true, literal("[1,2]")),
            column("bytes", T::Bytea, true, literal("00ff")),
        ],
        primary_key: Some(DesignerKey {
            name: None,
            columns: vec!["id".into(), "whole".into()],
        }),
        uniques: vec![DesignerKey {
            name: Some("one token".into()),
            columns: vec!["token".into()],
        }],
        comment: Some("Parcels the designer's test created".into()),
    }
}
async fn rows(s: &mut Session, text: &str) -> Vec<Vec<Option<String>>> {
    let mut seen = Vec::new();
    s.operation()
        .unwrap()
        .run(text, &[], PageLimits::default(), |event| {
            if let Event::Page(page) = event {
                seen.extend(page.rows.into_iter().map(|row| {
                    row.into_iter()
                        .map(|v| match v {
                            Value::Null => None,
                            Value::Bool(b) => Some(b.to_string()),
                            Value::Text(t) => Some(t),
                            other => panic!("cast the column to text: {other:?}"),
                        })
                        .collect()
                }));
            }
            ready(Ok(()))
        })
        .await
        .unwrap();
    seen
}

#[tokio::test]
#[ignore = "Run crates/postgres/tests/designer_fixture.py for an isolated PostgreSQL server."]
async fn verified_table_creation() {
    let f = Fixture::from_env();
    let schema = "dispatch";
    let table = "New \"Parcels\"";
    let mut reader = f.login("ds_reader").await;
    let mut owner = f.owner().await;
    let mut observer = f.owner().await;
    let d = creation(every_type());

    // A role without CREATE on the schema can read the review but is not admitted.
    let read_base = vacancy(&mut reader, schema, table).await.unwrap();
    assert!(read_base.is_absent() && !read_base.can_alter);
    assert_eq!(
        prepare(&mut reader, &read_base, &d).await.unwrap_err().kind,
        Failure::Denied
    );
    // An occupied table name is refused with PostgreSQL's duplicate_table code.
    let taken = vacancy(&mut owner, schema, "Shipment Items")
        .await
        .unwrap_err();
    assert_eq!(taken.sqlstate.as_deref(), Some("42P07"));
    assert_eq!(
        vacancy(&mut owner, "pg_catalog", table)
            .await
            .unwrap_err()
            .kind,
        Failure::Denied
    );

    let base = vacancy(&mut owner, schema, table).await.unwrap();
    assert!(base.is_absent() && base.can_alter && base.fingerprint == ABSENT);
    // A key name that an existing relation in the schema already uses is refused.
    let mut clash = every_type();
    clash.uniques[0].name = Some("occupied key".into());
    assert_eq!(
        prepare(&mut owner, &base, &creation(clash))
            .await
            .unwrap_err()
            .kind,
        Failure::Database
    );

    let mut writer = f.owner().await;
    let plan = prepare(&mut writer, &base, &d).await.unwrap();
    assert_eq!(plan.sql, preview(&base, &d).unwrap());
    assert!(plan.sql[0].starts_with("CREATE TABLE \"dispatch\".\"New \"\"Parcels\"\"\" ("));
    // The reviewing session is still open, so nothing can be concluded yet.
    assert_eq!(
        verify(&mut observer, &plan, None)
            .await
            .unwrap()
            .verification,
        V::WriterActive
    );
    let mut digest = None;
    let mut statements = 0;
    let outcome = apply(&mut writer, &plan, |hash| {
        match hash {
            Some(hash) => digest = Some(hash),
            None => statements += 1,
        }
        ready(true)
    })
    .await;
    assert!(matches!(outcome, Outcome::Committed), "{outcome:?}");
    assert_eq!(statements, 2);
    let digest = digest.unwrap();
    let seen = verify(&mut observer, &plan, Some(&digest)).await.unwrap();
    assert_eq!(seen.verification, V::Expected);
    let live = seen.baseline.unwrap();
    // The receipt names the created relation as well as its fingerprint.
    assert_eq!(digest, format!("{}/{}", live.table_oid, live.fingerprint));
    let shape: Vec<(&str, &str, bool)> = live
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.native_type.as_str(), c.nullable))
        .collect();
    assert_eq!(
        shape,
        [
            ("id", "bigint", false),
            ("small", "smallint", true),
            ("whole", "integer", false),
            ("amount", "numeric(12,2)", false),
            ("ratio", "real", true),
            ("precise", "double precision", true),
            ("flag", "boolean", false),
            ("note", "text", true),
            ("Label \"x\"", "character varying(80)", false),
            ("code", "character(3)", true),
            ("day", "date", true),
            ("at", "time without time zone", true),
            ("seen", "timestamp without time zone", true),
            ("created", "timestamp with time zone", false),
            ("token", "uuid", false),
            ("raw", "json", true),
            ("doc", "jsonb", true),
            ("bytes", "bytea", true),
        ]
    );
    // An independent session sees the reviewed defaults produce the reviewed values.
    sql(
        &mut observer,
        "INSERT INTO dispatch.\"New \"\"Parcels\"\"\" DEFAULT VALUES",
    )
    .await;
    let stored = rows(
        &mut observer,
        "SELECT id::text,small::text,whole::text,amount::text,ratio::text,precise::text,flag::text,\
         note,\"Label \"\"x\"\"\",code,day=CURRENT_DATE,at::text,seen::text,created IS NOT NULL,\
         token IS NOT NULL,raw::text,doc::text,encode(bytes,'hex'),\
         obj_description('dispatch.\"New \"\"Parcels\"\"\"'::regclass,'pg_class') \
         FROM dispatch.\"New \"\"Parcels\"\"\"",
    )
    .await;
    let expected = [
        Some("1"),
        Some("-7"),
        Some("42"),
        Some("-12.50"),
        Some("1.5"),
        Some("2500"),
        Some("true"),
        None,
        Some("it's \\ new"),
        None,
        Some("true"),
        Some("09:30:00"),
        Some("2026-12-03 09:30:00.25"),
        Some("true"),
        Some("true"),
        Some("{\"a\":\"it's\"}"),
        Some("[1, 2]"),
        Some("00ff"),
        Some("Parcels the designer's test created"),
    ];
    assert_eq!(
        stored,
        vec![
            expected
                .iter()
                .map(|v| v.map(str::to_owned))
                .collect::<Vec<_>>()
        ]
    );

    // The same review cannot run twice, and the name is now occupied.
    let mut writer = f.owner().await;
    let again = apply(&mut writer, &plan, |_| ready(true)).await;
    assert!(
        matches!(&again, Outcome::RolledBack(e) | Outcome::Rejected(e) if e.sqlstate.as_deref() == Some("42P07")),
        "{again:?}"
    );
    assert_eq!(
        vacancy(&mut owner, schema, table)
            .await
            .unwrap_err()
            .sqlstate
            .as_deref(),
        Some("42P07")
    );

    // A table another session creates between review and apply is never touched.
    let racing = creation(DesignerTableDraft {
        columns: vec![column("id", DesignerType::Integer, true, None)],
        primary_key: None,
        uniques: Vec::new(),
        comment: None,
    });
    let race_base = vacancy(&mut owner, schema, "race").await.unwrap();
    let mut writer = f.owner().await;
    let race = prepare(&mut writer, &race_base, &racing).await.unwrap();
    sql(&mut observer, "CREATE TABLE dispatch.race(other text)").await;
    let lost = apply(&mut writer, &race, |_| ready(true)).await;
    assert!(
        matches!(&lost, Outcome::RolledBack(e) if e.sqlstate.as_deref() == Some("42P07")),
        "{lost:?}"
    );
    assert_eq!(proof(&mut observer, &race, None).await, V::Different);
    assert_eq!(
        rows(&mut observer, "SELECT count(*)::text FROM information_schema.columns WHERE table_schema='dispatch' AND table_name='race' AND column_name='other'").await,
        vec![vec![Some("1".to_owned())]]
    );

    // A default the column could never store is refused before any SQL is shown.
    let mut overflow = column("amount", DesignerType::Numeric, true, literal("12345.6"));
    overflow.precision = Some(3);
    overflow.scale = Some(1);
    let fail_base = vacancy(&mut owner, schema, "withdrawn").await.unwrap();
    let unstorable = creation(DesignerTableDraft {
        columns: vec![overflow],
        primary_key: None,
        uniques: Vec::new(),
        comment: None,
    });
    assert_eq!(
        preview(&fail_base, &unstorable).unwrap_err().kind,
        Failure::Limit
    );

    // An approval withdrawn after CREATE TABLE ran rolls the new table back.
    let failing = creation(DesignerTableDraft {
        columns: vec![column("id", DesignerType::Integer, true, None)],
        primary_key: None,
        uniques: Vec::new(),
        comment: Some("never committed".into()),
    });
    let mut writer = f.owner().await;
    let fail = prepare(&mut writer, &fail_base, &failing).await.unwrap();
    assert_eq!(fail.sql.len(), 2);
    let mut asked = 0;
    let failed = apply(&mut writer, &fail, |_| {
        asked += 1;
        ready(asked < 2)
    })
    .await;
    assert!(
        matches!(&failed, Outcome::RolledBack(e) if e.kind == Failure::Cancelled),
        "{failed:?}"
    );
    assert_eq!(asked, 2);
    assert_eq!(proof(&mut observer, &fail, None).await, V::Baseline);
    assert!(
        vacancy(&mut owner, schema, "withdrawn")
            .await
            .unwrap()
            .is_absent()
    );

    // A withdrawn approval before the first statement leaves nothing behind.
    let cancel_base = vacancy(&mut owner, schema, "cancelled").await.unwrap();
    let mut writer = f.owner().await;
    let cancelled = prepare(&mut writer, &cancel_base, &racing).await.unwrap();
    let stopped = apply(&mut writer, &cancelled, |_| ready(false)).await;
    assert!(
        matches!(&stopped, Outcome::RolledBack(e) if e.kind == Failure::Cancelled),
        "{stopped:?}"
    );
    assert_eq!(proof(&mut observer, &cancelled, None).await, V::Baseline);

    // A discarded COMMIT acknowledgement is unknown until a fresh session verifies it.
    let unknown_base = vacancy(&mut owner, schema, "unacknowledged").await.unwrap();
    // The first table already owns the explicit key name, so this one takes the default.
    let mut second = every_type();
    second.uniques[0].name = None;
    let (unknown, hash) = lost_receipt(&f, &unknown_base, &creation(second)).await;
    assert_eq!(
        proof(&mut observer, &unknown, Some(&hash)).await,
        V::Expected
    );
    // Without the recorded fingerprint the same table cannot be claimed as expected.
    assert_eq!(proof(&mut observer, &unknown, None).await, V::Different);
    // A committed creation whose table is renamed leaves the name free. That is reported
    // as the created table living elsewhere, never as a creation that did not commit.
    sql(
        &mut observer,
        "ALTER TABLE dispatch.unacknowledged RENAME TO \"moved away\"",
    )
    .await;
    let moved = verify(&mut observer, &unknown, Some(&hash)).await.unwrap();
    assert_eq!(moved.verification, V::Different);
    let found = moved.baseline.unwrap();
    assert_eq!(
        (found.schema.as_str(), found.table.as_str()),
        ("dispatch", "moved away")
    );
    assert!(
        vacancy(&mut owner, schema, "unacknowledged")
            .await
            .unwrap()
            .is_absent()
    );
    // Something else taking the name is not read or locked, and is not an error.
    sql(
        &mut observer,
        "CREATE VIEW dispatch.unacknowledged AS SELECT 1 AS one",
    )
    .await;
    let still_moved = verify(&mut observer, &unknown, Some(&hash)).await.unwrap();
    assert_eq!(still_moved.verification, V::Different);
    assert_eq!(still_moved.baseline.unwrap().table, "moved away");
    for held in [
        "CREATE SEQUENCE dispatch.withdrawn",
        "CREATE TYPE dispatch.cancelled AS ENUM ('a')",
    ] {
        sql(&mut observer, held).await;
    }
    for settled in [&fail, &cancelled] {
        let held = verify(&mut observer, settled, None).await.unwrap();
        assert_eq!(held.verification, V::Different);
        assert!(held.baseline.is_none());
    }
    for restore in [
        "DROP VIEW dispatch.unacknowledged",
        "DROP SEQUENCE dispatch.withdrawn",
        "DROP TYPE dispatch.cancelled",
        "ALTER TABLE dispatch.\"moved away\" RENAME TO unacknowledged",
    ] {
        sql(&mut observer, restore).await;
    }
    assert_eq!(
        proof(&mut observer, &unknown, Some(&hash)).await,
        V::Expected
    );

    // Default privileges are part of the review. A change after the review makes it stale,
    // and a table created with them verifies against the receipt that recorded them.
    let plain_base = vacancy(&mut owner, schema, "granted").await.unwrap();
    assert!(plain_base.definitions.is_empty());
    let mut writer = f.owner().await;
    let outdated = prepare(&mut writer, &plain_base, &racing).await.unwrap();
    sql(
        &mut observer,
        "ALTER DEFAULT PRIVILEGES IN SCHEMA dispatch GRANT SELECT ON TABLES TO ds_reader",
    )
    .await;
    let refused = apply(&mut writer, &outdated, |_| ready(true)).await;
    assert!(
        matches!(&refused, Outcome::RolledBack(e) if e.kind == Failure::Stale),
        "{refused:?}"
    );
    assert_eq!(
        prepare(&mut owner, &plain_base, &racing)
            .await
            .unwrap_err()
            .kind,
        Failure::Stale
    );
    let granted_base = vacancy(&mut owner, schema, "granted").await.unwrap();
    assert_eq!(granted_base.definitions.len(), 1);
    let privilege = &granted_base.definitions[0];
    assert_eq!(
        (privilege.kind.as_str(), privilege.name.as_str()),
        ("default privilege", "this schema")
    );
    assert!(
        privilege.definition.contains("ds_reader=r/ds_designer"),
        "{}",
        privilege.definition
    );
    let mut writer = f.owner().await;
    let granted = prepare(&mut writer, &granted_base, &racing).await.unwrap();
    let mut receipt = None;
    let created = apply(&mut writer, &granted, |hash| {
        receipt = receipt.take().or(hash);
        ready(true)
    })
    .await;
    assert!(matches!(created, Outcome::Committed), "{created:?}");
    assert_eq!(
        proof(&mut observer, &granted, receipt.as_deref()).await,
        V::Expected
    );
    sql(&mut reader, "SELECT id FROM dispatch.granted").await;
    for restore in [
        "ALTER DEFAULT PRIVILEGES IN SCHEMA dispatch REVOKE SELECT ON TABLES FROM ds_reader",
        "DROP TABLE dispatch.granted",
    ] {
        sql(&mut observer, restore).await;
    }

    // A later outside change is reported as different.
    sql(
        &mut observer,
        "ALTER TABLE dispatch.unacknowledged ADD COLUMN extra text",
    )
    .await;
    assert_eq!(
        proof(&mut observer, &unknown, Some(&hash)).await,
        V::Different
    );

    for name in ["\"New \"\"Parcels\"\"\"", "race", "unacknowledged"] {
        sql(&mut observer, &format!("DROP TABLE dispatch.{name}")).await;
    }
    assert_eq!(
        proof(&mut observer, &plan, Some(&digest)).await,
        V::Baseline
    );
}

async fn lost_receipt(f: &Fixture, base: &Baseline, change: &DesignerDraft) -> (Plan, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let proxy = tokio::spawn(commit_reply::drop_commit_reply(listener, f.port));
    let mut loopback = Config::new();
    loopback
        .host("127.0.0.1")
        .port(port)
        .user("ds_designer")
        .dbname("fixture_db")
        .password(&f.pw);
    let mut writer = Session::connect_loopback_fixture(loopback).await.unwrap();
    let p = prepare(&mut writer, base, change).await.unwrap();
    let mut digest = None;
    let status = apply(&mut writer, &p, |h| {
        if let Some(h) = h {
            digest = Some(h);
        }
        ready(true)
    })
    .await;
    assert!(matches!(status, Outcome::CommitUnknown(_)), "{status:?}");
    proxy.await.unwrap().unwrap();
    (p, digest.unwrap())
}

#[tokio::test]
#[ignore = "Runs before the disposable server restarts in designer_fixture.py."]
async fn capture_receipt_before_restart() {
    let root = PathBuf::from(env::var_os("DS_DESIGNER_ROOT").unwrap());
    let f = Fixture::from_env();
    let mut owner = f.owner().await;
    let before = capture(&mut owner, "dispatch", "restart_receipt")
        .await
        .unwrap();
    assert!(before.cluster.is_some());
    let (p, digest) = lost_receipt(&f, &before, &draft("restart proof", None)).await;
    let after = capture(&mut owner, "dispatch", "restart_receipt")
        .await
        .unwrap();
    fs::write(
        root.join("restart-receipt.json"),
        serde_json::to_vec(&(p, digest, after)).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
#[ignore = "Runs after the disposable server restarts in designer_fixture.py."]
async fn verify_after_restart() {
    let root = PathBuf::from(env::var_os("DS_DESIGNER_ROOT").unwrap());
    let f = Fixture::from_env();
    let (p, digest, after): (Plan, String, Baseline) =
        serde_json::from_slice(&fs::read(root.join("restart-receipt.json")).unwrap()).unwrap();
    let restricted: Plan =
        serde_json::from_slice(&fs::read(root.join("restricted-receipt.json")).unwrap()).unwrap();
    let mut owner = f.owner().await;
    let current = capture(&mut owner, "dispatch", "restart_receipt")
        .await
        .unwrap();
    assert_ne!(after.server_start, current.server_start);
    assert_eq!(after.fingerprint, current.fingerprint);
    assert!(!after.same_target(&current));
    assert!(after.same_verification_target(&current));
    assert!(!after.different_object(&current));
    assert_eq!(proof(&mut owner, &p, Some(&digest)).await, V::Expected);
    assert_eq!(
        prepare(&mut owner, &after, &draft("stale write", None))
            .await
            .unwrap_err()
            .kind,
        Failure::Stale
    );
    assert_eq!(
        verify(&mut owner, &restricted, None)
            .await
            .unwrap_err()
            .kind,
        Failure::Stale
    );
    sql(
        &mut owner,
        "ALTER TABLE dispatch.restart_receipt RENAME TO old_restart_receipt",
    )
    .await;
    sql(
        &mut owner,
        "CREATE TABLE dispatch.restart_receipt(id integer)",
    )
    .await;
    let replacement = capture(&mut owner, "dispatch", "restart_receipt")
        .await
        .unwrap();
    assert!(after.different_object(&replacement));
    assert_eq!(
        verify(&mut owner, &p, Some(&digest))
            .await
            .unwrap_err()
            .kind,
        Failure::Stale
    );
}
