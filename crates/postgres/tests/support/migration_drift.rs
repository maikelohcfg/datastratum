//! Drift step types on the development fixture: drops, a replaced index, and a
//! CHECK constraint added NOT VALID and validated in a second transaction.
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const STATUSES_OK: &str = "'open'::text, 'paid'::text, 'shipped'::text, 'refunded'::text";
const STATUSES_STRICT: &str = "'open'::text, 'paid'::text";

async fn drift(schema: &str, statuses: &str) -> (Target, Vec<MigrationStep>) {
    let mut admin = session().await;
    rows(
        &mut admin,
        &format!("GRANT USAGE,CREATE ON SCHEMA {schema} TO ds_writer"),
    )
    .await;
    let mut s = writer().await;
    for sql in [
        format!(
            "CREATE TABLE {schema}.orders (id integer, status text NOT NULL, customer_id integer,
             placed_at timestamptz, legacy text, note text DEFAULT 'x',
             CONSTRAINT orders_status_check CHECK (status IN ('open','paid','shipped')))"
        ),
        format!("CREATE INDEX orders_lookup ON {schema}.orders (customer_id)"),
        format!("CREATE INDEX orders_extra ON {schema}.orders (id)"),
        format!(
            "INSERT INTO {schema}.orders VALUES (1,'open',1,now(),'l','n'),(2,'shipped',1,now(),'l','n')"
        ),
    ] {
        rows(&mut s, &sql).await;
    }
    let c = snapshot::capture(&mut s, schema).await.unwrap();
    assert!(c.content.table_constraints);
    let key = &c.content.tables[0].keys[..];
    assert!(
        matches!(key, [k] if k.kind == datastratum_core::SnapshotKeyKind::Check && k.name == "orders_status_check"
            && k.definition.as_deref() == Some("CHECK ((status = ANY (ARRAY['open'::text, 'paid'::text, 'shipped'::text])))")),
        "{key:?}"
    );
    let target = Target {
        database: c.database,
        schema: schema.into(),
        role: c.role,
        server: c.server,
        database_oid: c.database_oid,
        schema_oid: Some(c.schema_oid),
        fingerprint: c.fingerprint,
    };
    let t = format!("\"{schema}\".\"orders\"");
    let steps = [
        (Kind::DropCheck, ComparisonKind::Key, "orders_status_check",
            format!("ALTER TABLE ONLY {t}\n  DROP CONSTRAINT \"orders_status_check\";")),
        (Kind::DropIndex, ComparisonKind::Index, "orders_extra",
            format!("DROP INDEX \"{schema}\".\"orders_extra\";")),
        (Kind::DropColumn, ComparisonKind::Column, "legacy",
            format!("ALTER TABLE ONLY {t}\n  DROP COLUMN \"legacy\";")),
        (Kind::AddColumn, ComparisonKind::Column, "phone",
            format!("ALTER TABLE ONLY {t}\n  ADD COLUMN \"phone\" pg_catalog.text;")),
        (Kind::DropDefault, ComparisonKind::Column, "note",
            format!("ALTER TABLE ONLY {t}\n  ALTER COLUMN \"note\" DROP DEFAULT;")),
        (Kind::BuildReplacementIndex, ComparisonKind::Index, "orders_lookup",
            format!("CREATE INDEX \"orders_lookup_ds_replacement\" ON {t} USING btree (\"customer_id\", \"placed_at\" DESC);")),
        (Kind::DropIndex, ComparisonKind::Index, "orders_lookup",
            format!("DROP INDEX \"{schema}\".\"orders_lookup\";")),
        (Kind::RenameIndex, ComparisonKind::Index, "orders_lookup",
            format!("ALTER INDEX \"{schema}\".\"orders_lookup_ds_replacement\"\n  RENAME TO \"orders_lookup\";")),
        (Kind::AddCheck, ComparisonKind::Key, "orders_status_check",
            format!("ALTER TABLE ONLY {t}\n  ADD CONSTRAINT \"orders_status_check\" CHECK ((\"status\" = ANY (ARRAY[{statuses}]))) NOT VALID;")),
        (Kind::ValidateCheck, ComparisonKind::Key, "orders_status_check",
            format!("ALTER TABLE ONLY {t}\n  VALIDATE CONSTRAINT \"orders_status_check\";")),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (kind, object, name, sql))| step(i as u32 + 1, kind, object, name, sql))
    .collect::<Vec<_>>();
    let mut steps = steps;
    steps[9].definition = Some(reviewed_check(statuses));
    (target, steps)
}

/// The constraint as PostgreSQL reports it once validated.
fn reviewed_check(statuses: &str) -> String {
    format!("CHECK ((status = ANY (ARRAY[{statuses}])))")
}

fn step(number: u32, kind: Kind, object: ComparisonKind, name: &str, sql: String) -> MigrationStep {
    MigrationStep {
        number,
        kind,
        object: ComparisonObject {
            table: "orders".into(),
            kind: object,
            name: name.into(),
        },
        sql,
        depends_on: vec![],
        effect: String::new(),
        lock: String::new(),
        preconditions: vec![],
        risk: risk(),
        transaction: if kind == Kind::ValidateCheck && number > 1 {
            2
        } else {
            1
        },
        definition: None,
    }
}

/// Forward every reply except the CommandComplete of the given COMMIT, counted from 1.
async fn drop_nth_commit_reply(
    listener: TcpListener,
    fixture_port: u16,
    nth: usize,
) -> std::io::Result<()> {
    let (client, _) = listener.accept().await?;
    let upstream = TcpStream::connect(("127.0.0.1", fixture_port)).await?;
    let (mut requests, mut replies) = client.into_split();
    let (mut source, mut destination) = upstream.into_split();
    let forward_requests = tokio::io::copy(&mut requests, &mut destination);
    let reply_until_commit = async {
        let mut seen = 0;
        loop {
            let mut header = [0; 5];
            source.read_exact(&mut header).await?;
            let len = u32::from_be_bytes(header[1..5].try_into().unwrap()) as usize;
            assert!((4..=8 * 1024 * 1024).contains(&len));
            let mut body = vec![0; len - 4];
            source.read_exact(&mut body).await?;
            if header[0] == b'C' && body == b"COMMIT\0" {
                seen += 1;
                if seen == nth {
                    return Ok(());
                }
            }
            replies.write_all(&header).await?;
            replies.write_all(&body).await?;
        }
    };
    tokio::select! {
        result = reply_until_commit => result,
        result = forward_requests => { result?; Err(std::io::Error::other("client closed before the fixture observed COMMIT")) }
    }
}

struct Observed {
    legacy: bool,
    phone: bool,
    note_default: bool,
    extra: bool,
    lookup: String,
    check: Option<(bool, String)>,
}
async fn observe(schema: &str) -> Observed {
    let mut s = session().await;
    let one = |r: Vec<datastratum_core::Row>| r[0][0].clone();
    let attr = |name: &str| {
        format!(
            "SELECT EXISTS(SELECT FROM pg_attribute WHERE attrelid='{schema}.orders'::regclass AND attname='{name}' AND NOT attisdropped)"
        )
    };
    let legacy = one(rows(&mut s, &attr("legacy")).await) == Value::Bool(true);
    let phone = one(rows(&mut s, &attr("phone")).await) == Value::Bool(true);
    let note_default = one(rows(&mut s, &format!("SELECT EXISTS(SELECT FROM pg_attrdef d JOIN pg_attribute a ON a.attrelid=d.adrelid AND a.attnum=d.adnum WHERE d.adrelid='{schema}.orders'::regclass AND a.attname='note')")).await) == Value::Bool(true);
    let extra = one(rows(
        &mut s,
        &format!("SELECT to_regclass('{schema}.orders_extra') IS NOT NULL"),
    )
    .await)
        == Value::Bool(true);
    let Value::Text(lookup) = one(rows(
        &mut s,
        &format!("SELECT pg_get_indexdef('{schema}.orders_lookup'::regclass)"),
    )
    .await) else {
        panic!()
    };
    let check = rows(&mut s, &format!("SELECT convalidated, pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid='{schema}.orders'::regclass AND conname='orders_status_check'")).await;
    let check = check.first().map(|r| match (&r[0], &r[1]) {
        (Value::Bool(v), Value::Text(d)) => (*v, d.clone()),
        other => panic!("{other:?}"),
    });
    Observed {
        legacy,
        phone,
        note_default,
        extra,
        lookup,
        check,
    }
}
fn assert_first_transaction(o: &Observed) {
    assert!(!o.legacy && o.phone && !o.note_default && !o.extra);
    assert!(
        o.lookup
            .ends_with("USING btree (customer_id, placed_at DESC)"),
        "{}",
        o.lookup
    );
}

fn phases_through(steps: usize, validating: bool) -> Vec<migration::Phase> {
    let mut phases: Vec<_> = (1..=9).map(migration::Phase::Step).collect();
    phases.push(migration::Phase::Committing);
    if validating {
        phases.extend([
            migration::Phase::Validating,
            migration::Phase::Step(10),
            migration::Phase::Committing,
        ]);
    }
    assert!(steps == 10);
    phases
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn applies_drift_steps_and_validates_after_the_first_commit() {
    // 0: every reply arrives. 1: the first COMMIT reply is lost. 2: the validation COMMIT reply is lost.
    for lose in [0, 1, 2] {
        with_schema(|schema| async move {
            let (target, steps) = drift(&schema, STATUSES_OK).await;
            let (mut s, proxy) = if lose > 0 {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let port = listener.local_addr().unwrap().port();
                let proxy = tokio::spawn(drop_nth_commit_reply(listener, fixture_port(), lose));
                let s = Session::connect_loopback_fixture(writer_config(port))
                    .await
                    .unwrap();
                (s, Some(proxy))
            } else {
                (writer().await, None)
            };
            let id = migration::preflight(&mut s, &target, &steps).await.unwrap();
            let (_tx, rx) = watch::channel(false);
            let mut phases = vec![];
            let outcome = migration::apply(&mut s, &target, &steps, &id, &EXECUTION, rx, |p| {
                phases.push(p);
                ready(true)
            })
            .await;
            assert_eq!(phases, phases_through(steps.len(), lose != 1));
            if let Some(proxy) = proxy {
                proxy.await.unwrap().unwrap();
                let Outcome::CommitUnknown(e) = &outcome else {
                    panic!("{outcome:?}")
                };
                if lose == 2 {
                    assert!(
                        e.message.starts_with("The first transaction committed."),
                        "{}",
                        e.message
                    );
                }
            } else {
                assert_eq!(outcome, Outcome::Committed);
            }
            // The outcome is established only from a fresh session after the writer ended.
            assert!(
                migration::verify(&mut writer().await, &target, &id)
                    .await
                    .unwrap()
                    .is_some()
            );
            let o = observe(&schema).await;
            assert_first_transaction(&o);
            let (validated, def) = o.check.unwrap();
            assert_eq!(validated, lose != 1);
            assert!(def.contains("'refunded'::text"), "{def}");
            assert_eq!(def.ends_with("NOT VALID"), lose == 1);
        })
        .await;
    }
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn reports_a_failed_validation_and_recovers_with_a_validation_only_plan() {
    with_schema(|schema| async move {
        let (target, steps) = drift(&schema, STATUSES_STRICT).await;
        let mut s = writer().await;
        let id = migration::preflight(&mut s, &target, &steps).await.unwrap();
        let (_tx, rx) = watch::channel(false);
        let mut phases = vec![];
        let outcome = migration::apply(&mut s, &target, &steps, &id, &EXECUTION, rx, |p| {
            phases.push(p);
            ready(true)
        })
        .await;
        // Validation started after the first COMMIT and stopped at VALIDATE CONSTRAINT.
        assert_eq!(phases, phases_through(10, true)[..12].to_vec());
        let Outcome::Partial(e) = &outcome else { panic!("{outcome:?}") };
        assert_eq!(e.sqlstate.as_deref(), Some("23514"));
        assert_eq!(
            e.message,
            "PostgreSQL reported: check constraint \"orders_status_check\" of relation \"orders\" is violated by some row."
        );
        let o = observe(&schema).await;
        assert_first_transaction(&o);
        let (validated, def) = o.check.unwrap();
        assert!(!validated && def.ends_with("NOT VALID"), "{def}");
        // The NOT VALID constraint still checks new rows.
        let mut other = writer().await;
        let refused = other.operation().unwrap().run(
            &format!("INSERT INTO {schema}.orders(id,status) VALUES (3,'shipped')"),
            &[], datastratum_postgres::PageLimits::default(), |_| ready(Ok(())),
        ).await;
        assert!(matches!(refused, Err(datastratum_postgres::Error::Database { sqlstate, .. }) if sqlstate == "23514"));
        // Recovery: correct the rows, capture again and run only the validation.
        rows(&mut other, &format!("UPDATE {schema}.orders SET status='paid' WHERE status='shipped'")).await;
        let fresh = snapshot::capture(&mut other, &schema).await.unwrap();
        let recovered = Target { fingerprint: fresh.fingerprint, ..target.clone() };
        let mut only = vec![step(1, Kind::ValidateCheck, ComparisonKind::Key, "orders_status_check",
            format!("ALTER TABLE ONLY \"{schema}\".\"orders\"\n  VALIDATE CONSTRAINT \"orders_status_check\";"))];
        only[0].definition = Some(reviewed_check(STATUSES_STRICT));
        // The previous plan is refused against the changed target.
        assert_eq!(migration::preflight(&mut writer().await, &target, &steps).await.unwrap_err().kind, Failure::Stale);
        let mut s = writer().await;
        let id = migration::preflight(&mut s, &recovered, &only).await.unwrap();
        let (_tx, rx) = watch::channel(false);
        let outcome = migration::apply(&mut s, &recovered, &only, &id, &EXECUTION, rx, |_| ready(true)).await;
        assert_eq!(outcome, Outcome::Committed);
        assert!(observe(&schema).await.check.unwrap().0);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn refuses_a_stale_drift_plan_and_keeps_every_target_object() {
    with_schema(|schema| async move {
        let (target, steps) = drift(&schema, STATUSES_OK).await;
        let mut s = writer().await;
        let id = migration::preflight(&mut s, &target, &steps).await.unwrap();
        // A concurrent definition change after approval makes the reviewed plan stale.
        rows(
            &mut writer().await,
            &format!("ALTER TABLE {schema}.orders ALTER COLUMN note SET DEFAULT 'y'"),
        )
        .await;
        let (_tx, rx) = watch::channel(false);
        let mut phases = vec![];
        let outcome = migration::apply(&mut s, &target, &steps, &id, &EXECUTION, rx, |p| {
            phases.push(p);
            ready(true)
        })
        .await;
        assert!(phases.is_empty(), "{phases:?}");
        assert!(
            matches!(&outcome, Outcome::RolledBack(e) if e.kind == Failure::Stale),
            "{outcome:?}"
        );
        let o = observe(&schema).await;
        assert!(o.legacy && !o.phone && o.note_default && o.extra);
        assert!(o.lookup.ends_with("USING btree (customer_id)"));
        assert!(o.check.unwrap().0);
        // A plan whose validation is not the trailing second transaction is refused before any SQL.
        let mut reordered = steps.clone();
        reordered[9].transaction = 1;
        reordered[3].transaction = 2;
        assert_eq!(
            migration::preflight(&mut writer().await, &target, &reordered)
                .await
                .unwrap_err()
                .kind,
            Failure::Limit
        );
    })
    .await;
}

async fn writable(schema: &str) -> Session {
    rows(
        &mut session().await,
        &format!("GRANT USAGE,CREATE ON SCHEMA {schema} TO ds_writer"),
    )
    .await;
    writer().await
}
fn bound(target: &Target, c: snapshot::CapturedSchema) -> Target {
    Target {
        fingerprint: c.fingerprint,
        schema_oid: Some(c.schema_oid),
        ..target.clone()
    }
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn validation_refuses_a_constraint_replaced_between_the_two_commits() {
    with_schema(|schema| async move {
        let (target, steps) = drift(&schema, STATUSES_OK).await;
        let mut s = writer().await;
        let id = migration::preflight(&mut s, &target, &steps).await.unwrap();
        let (_tx, rx) = watch::channel(false);
        // After the first COMMIT, another session replaces the constraint with
        // a different expression under the same name, still NOT VALID.
        let other = std::sync::Arc::new(tokio::sync::Mutex::new(writer().await));
        let swap = format!(
            "ALTER TABLE {schema}.orders DROP CONSTRAINT orders_status_check,
             ADD CONSTRAINT orders_status_check CHECK (status IN ('open','paid','shipped','void')) NOT VALID"
        );
        let outcome = migration::apply(&mut s, &target, &steps, &id, &EXECUTION, rx, |p| {
            let (other, swap) = (other.clone(), swap.clone());
            async move {
                if p == migration::Phase::Validating {
                    rows(&mut *other.lock().await, &swap).await;
                }
                true
            }
        })
        .await;
        let Outcome::Partial(e) = &outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(e.kind, Failure::Stale);
        assert_eq!(
            e.message,
            "A constraint to validate no longer has the reviewed expression. It stays NOT VALID."
        );
        let o = observe(&schema).await;
        assert_first_transaction(&o);
        let (validated, def) = o.check.unwrap();
        assert!(!validated && def.contains("'void'::text") && def.ends_with("NOT VALID"), "{def}");
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn refuses_to_drop_or_replace_the_replica_identity_index() {
    with_schema(|schema| async move {
        let mut s = writable(&schema).await;
        for sql in [
            format!("CREATE TABLE {schema}.ledger (id integer NOT NULL, note text)"),
            format!("CREATE UNIQUE INDEX ledger_identity ON {schema}.ledger (id)"),
        ] {
            rows(&mut s, &sql).await;
        }
        let before = snapshot::capture(&mut s, &schema).await.unwrap();
        assert_eq!(before.content.tables[0].indexes[0].replica_identity, None);
        rows(
            &mut s,
            &format!("ALTER TABLE {schema}.ledger REPLICA IDENTITY USING INDEX ledger_identity"),
        )
        .await;
        let marked = snapshot::capture(&mut s, &schema).await.unwrap();
        assert_eq!(
            marked.content.tables[0].indexes[0].replica_identity,
            Some(true)
        );
        // A capture taken before the change no longer matches the live schema.
        assert_ne!(before.fingerprint, marked.fingerprint);
        let base = Target {
            database: marked.database.clone(),
            schema: schema.clone(),
            role: marked.role.clone(),
            server: marked.server.clone(),
            database_oid: marked.database_oid,
            schema_oid: Some(marked.schema_oid),
            fingerprint: String::new(),
        };
        let mut drop = step(
            1,
            Kind::DropIndex,
            ComparisonKind::Index,
            "ledger_identity",
            format!("DROP INDEX \"{schema}\".\"ledger_identity\";"),
        );
        drop.object.table = "ledger".into();
        let steps = vec![drop];
        let stale = migration::preflight(&mut writer().await, &bound(&base, before), &steps)
            .await
            .unwrap_err();
        assert_eq!(stale.kind, Failure::Stale);
        // Admission refuses it with its reason even against a current capture.
        let refused = migration::preflight(&mut writer().await, &bound(&base, marked), &steps)
            .await
            .unwrap_err();
        assert_eq!(refused.kind, Failure::Stale);
        assert!(
            refused.message.contains("replica identity"),
            "{}",
            refused.message
        );
        // The same index is an ordinary removal once it is no longer the replica identity.
        rows(
            &mut s,
            &format!("ALTER TABLE {schema}.ledger REPLICA IDENTITY DEFAULT"),
        )
        .await;
        let plain = snapshot::capture(&mut s, &schema).await.unwrap();
        assert_eq!(plain.content.tables[0].indexes[0].replica_identity, None);
        migration::preflight(&mut writer().await, &bound(&base, plain), &steps)
            .await
            .unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn runs_each_reviewed_statement_under_the_approved_bound() {
    with_schema(|schema| async move {
        let mut s = writable(&schema).await;
        for sql in [
            format!("CREATE TABLE {schema}.slow (id integer)"),
            format!("INSERT INTO {schema}.slow SELECT generate_series(1,3)"),
            // Each checked row waits 0.6 seconds, so validating all three takes about 1.8 seconds.
            format!(
                "CREATE FUNCTION {schema}.pause(integer) RETURNS boolean LANGUAGE plpgsql
                 AS $$ BEGIN PERFORM pg_sleep(0.6); RETURN true; END $$"
            ),
        ] {
            rows(&mut s, &sql).await;
        }
        let c = snapshot::capture(&mut s, &schema).await.unwrap();
        let target = Target {
            database: c.database.clone(),
            schema: schema.clone(),
            role: c.role.clone(),
            server: c.server.clone(),
            database_oid: c.database_oid,
            schema_oid: Some(c.schema_oid),
            fingerprint: c.fingerprint.clone(),
        };
        let mut check = step(
            1,
            Kind::AddCheck,
            ComparisonKind::Key,
            "slow_pause",
            format!("ALTER TABLE ONLY \"{schema}\".\"slow\"\n  ADD CONSTRAINT \"slow_pause\" CHECK (\"{schema}\".pause(id));"),
        );
        check.object.table = "slow".into();
        check.risk.data = datastratum_core::MigrationDataAccess::Validates;
        let steps = vec![check];
        let run = |seconds| {
            let (target, steps) = (target.clone(), steps.clone());
            async move {
                let mut s = writer().await;
                let id = migration::preflight(&mut s, &target, &steps).await.unwrap();
                let (_tx, rx) = watch::channel(false);
                let execution = Execution {
                    statement_timeout: Duration::from_secs(seconds),
                    ..EXECUTION
                };
                migration::apply(&mut s, &target, &steps, &id, &execution, rx, |_| ready(true))
                    .await
            }
        };
        // Bounds outside the offered range are refused before any SQL.
        let outcome = run(0).await;
        assert!(matches!(&outcome, Outcome::Rejected(e) if e.kind == Failure::Limit), "{outcome:?}");
        // A one second bound stops the scan and PostgreSQL rolls the transaction back.
        let outcome = run(1).await;
        assert!(
            matches!(&outcome, Outcome::RolledBack(e) if e.sqlstate.as_deref() == Some("57014")),
            "{outcome:?}"
        );
        let exists = format!("SELECT EXISTS(SELECT FROM pg_constraint WHERE conname='slow_pause' AND conrelid='{schema}.slow'::regclass)");
        assert_eq!(rows(&mut session().await, &exists).await[0][0], Value::Bool(false));
        // The default 15 second bound lets the same statement finish.
        assert_eq!(run(15).await, Outcome::Committed);
        assert_eq!(rows(&mut session().await, &exists).await[0][0], Value::Bool(true));
    })
    .await;
}
