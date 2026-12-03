//! The seeded development to staging drift through the desktop commands, against
//! the project's own fixtures behind a loopback TLS terminator. Run it with
//! `apps/desktop/src-tauri/tests/postgres_migration_drift.py`.
use super::*;
use datastratum_core::Value as Cell;

struct Endpoint {
    name: &'static str,
    port: u16,
    password: String,
}
impl Endpoint {
    fn from_env(name: &'static str, prefix: &str) -> Self {
        let var = |k: &str| std::env::var(format!("DS_DRIFT_{prefix}_{k}")).unwrap();
        Self {
            name,
            port: var("PORT").parse().unwrap(),
            password: var("PASSWORD"),
        }
    }
}

impl Desktop {
    fn owner_profile(&self, e: &Endpoint) -> (Uuid, u32) {
        let profiles = self.app.state::<Profiles>();
        let (name, port) = (e.name.to_owned(), e.port);
        let secret = SecretValue::new(e.password.clone().into_bytes());
        block_on(profiles.run(move |r| {
            let view = r.open(None)?;
            let draft = uuid(&view.draft_id).unwrap();
            let mut fields = profile_fixture::fields(false);
            fields.name = name;
            fields.port = port;
            fields.database = "datastratum_fixture".into();
            fields.username = "ds_fixture".into();
            fields.environment = datastratum_core::ProfileEnvironment::Staging;
            r.accept_entry(
                draft,
                fields.clone(),
                Some(EntryChoice {
                    secret,
                    storage: ProfileStorage::Session,
                }),
            )?;
            let saved = r.save(draft, fields)?;
            Ok((
                uuid(saved.profile_id.as_ref().unwrap()).unwrap(),
                saved.revision,
            ))
        }))
        .unwrap()
    }
    fn live(&self, owner: (Uuid, u32)) -> LiveDatabase {
        let profiles = self.app.state::<Profiles>();
        block_on(async {
            profiles
                .run(move |r| r.saved_material(owner))
                .await
                .unwrap()
                .connect(profiles.fixture_ca())
                .await
                .unwrap()
        })
    }
    /// Save a complete capture of `public` the way the snapshot store publishes one.
    fn capture_public(&self, e: &Endpoint, owner: (Uuid, u32)) -> String {
        let mut live = self.live(owner);
        let capture = block_on(datastratum_postgres::snapshot::capture(
            &mut live.session,
            "public",
        ))
        .unwrap();
        block_on(live.session.close()).unwrap();
        assert!(capture.content.table_constraints);
        let t = WorkbenchTarget {
            database: "datastratum_fixture".into(),
            connection_name: e.name.into(),
            connection_id: owner.0.to_string(),
            connection_revision: owner.1,
            environment_launched: false,
            host: "localhost".into(),
            port: e.port,
            schema: "public".into(),
            ..super::super::super::tests::target()
        };
        let snaps = self.app.state::<Snapshots>();
        block_on(snaps.local().unwrap().call(move |db| {
            store::publish(db, Uuid::new_v4(), &t, &capture, &Switch::default(), || {
                Ok(())
            })
        }))
        .unwrap()
        .id
    }
    fn compare(&self, k: &Pair) -> Value {
        let page = self.call(
            "snapshot_compare_page",
            k,
            json!({"filter":null,"offset":0}),
        );
        println!(
            "DRIFT compare {} -> {}: counts {} items {}",
            &k.0[..8],
            &k.1[..8],
            page["counts"],
            page["items"]
        );
        page
    }
    fn plan(&self, k: &Pair) -> Value {
        let plan = self.call(
            "migration_plan_page",
            k,
            json!({"section":"steps","offset":0}),
        );
        assert_eq!(plan["state"], "ready", "{plan}");
        let kinds: Vec<_> = plan["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                format!(
                    "{} {} {} tx{} {}",
                    s["number"], s["kind"], s["object"]["name"], s["transaction"], s["risk"]
                )
            })
            .collect();
        println!(
            "DRIFT plan: destructive {} transactions {} omissions {}\n  {}",
            plan["destructiveSteps"],
            plan["transactionCount"],
            plan["omissionCount"],
            kinds.join("\n  ")
        );
        plan
    }
    fn approve(&self, k: &Pair, plan: &Value) -> Value {
        let sql = self.call(
            "migration_plan_sql",
            k,
            json!({"planFingerprint":plan["planFingerprint"],"offset":0}),
        );
        assert!(sql["nextOffset"].is_null());
        println!("DRIFT reviewed SQL:\n{}", sql["text"].as_str().unwrap());
        let s = self.call(
            "migration_apply_prepare",
            k,
            json!({"planFingerprint":plan["planFingerprint"]}),
        );
        assert_eq!(s["destructiveSteps"], plan["destructiveSteps"]);
        assert_eq!(
            self.call("migration_apply_connect", k, json!({}))["phase"],
            "connected"
        );
        let ready = self.call("migration_apply_check", k, json!({}));
        assert_eq!(ready["phase"], "ready", "{ready}");
        println!("DRIFT lock summary: {}", ready["lockSummary"]);
        ready
    }
    fn start(
        &self,
        k: &Pair,
        ready: &Value,
        confirmed: Value,
    ) -> std::result::Result<Value, String> {
        self.start_bound(k, ready, confirmed, "15s")
    }
    fn start_bound(
        &self,
        k: &Pair,
        ready: &Value,
        confirmed: Value,
        bound: &str,
    ) -> std::result::Result<Value, String> {
        let args = json!({"referenceId":k.0,"targetId":k.1,
            "planFingerprint":ready["planFingerprint"],"sqlHash":ready["sqlHash"],"approvalId":ready["approvalId"],
            "destructiveSteps":confirmed,"statementBound":bound});
        test_invoke(&self.window, "migration_apply_start", args).map_err(|e| e.to_string())
    }
    fn verify(&self, k: &Pair, run: &Value) -> Value {
        // The original backend ends shortly after its connection is gone.
        let mut s = self.call("migration_apply_verify", k, json!({"runId":run}));
        for _ in 0..25 {
            if s["verification"] != "writer_active" {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
            s = self.call("migration_apply_verify", k, json!({"runId":run}));
        }
        println!(
            "DRIFT verify: phase {} verification {} message {}",
            s["phase"], s["verification"], s["message"]
        );
        s
    }
}

fn query(session: &mut datastratum_postgres::Session, sql: &str) -> Vec<Vec<Cell>> {
    let mut rows = vec![];
    block_on(session.operation().unwrap().run(
        sql,
        &[],
        datastratum_postgres::PageLimits::default(),
        |event| {
            if let datastratum_postgres::Event::Page(page) = event {
                rows.extend(page.rows);
            }
            std::future::ready(Ok(()))
        },
    ))
    .unwrap();
    rows
}
fn text(v: &Cell) -> String {
    match v {
        Cell::Text(t) | Cell::Int64(t) => t.clone(),
        Cell::Bool(b) => b.to_string(),
        other => format!("{other:?}"),
    }
}

/// Independent catalog reads on a fresh owner session.
fn catalog(d: &Desktop, owner: (Uuid, u32)) -> Vec<String> {
    let mut live = d.live(owner);
    let rows = query(
        &mut live.session,
        "SELECT 'check', pg_get_constraintdef(c.oid) || ' · validated ' || c.convalidated FROM pg_constraint c
           WHERE c.conrelid='public.orders'::regclass AND c.conname='orders_status_check'
         UNION ALL SELECT 'index', pg_get_indexdef('public.orders_customer_lookup'::regclass)
         UNION ALL SELECT 'phone', coalesce((SELECT format_type(atttypid, atttypmod) || CASE WHEN attnotnull THEN ' NOT NULL' ELSE ' NULL' END
           FROM pg_attribute WHERE attrelid='public.customers'::regclass AND attname='phone' AND NOT attisdropped), 'absent')
         UNION ALL SELECT 'relfilenode', (SELECT relfilenode FROM pg_class WHERE oid='public.customers'::regclass)::text
           || ' ' || (SELECT relfilenode FROM pg_class WHERE oid='public.orders'::regclass)::text
         UNION ALL SELECT 'leftover', count(*)::text FROM pg_class WHERE relname LIKE '%ds_replacement%'",
    );
    block_on(live.session.close()).unwrap();
    let out: Vec<_> = rows
        .iter()
        .map(|r| format!("{}: {}", text(&r[0]), text(&r[1])))
        .collect();
    println!("DRIFT catalog:\n  {}", out.join("\n  "));
    out
}
/// Run fixture statements one at a time on a separate session. They contain no literal semicolons.
fn execute(d: &Desktop, owner: (Uuid, u32), sql: &str) {
    let mut live = d.live(owner);
    for statement in sql.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        query(&mut live.session, statement);
    }
    block_on(live.session.close()).unwrap();
}

const DEV_CHECK: &str = "check: CHECK ((status = ANY (ARRAY['open'::text, 'paid'::text, 'shipped'::text, 'refunded'::text])))";
const DEV_INDEX: &str = "index: CREATE INDEX orders_customer_lookup ON public.orders USING btree (customer_id, placed_at DESC)";

#[test]
#[ignore = "Run apps/desktop/src-tauri/tests/postgres_migration_drift.py with fresh development and staging fixtures."]
fn seeded_drift_applies_and_recovers_through_desktop_commands() {
    assert_eq!(
        std::env::var("DS_DRIFT_FIXTURE").as_deref(),
        Ok("project-fixtures")
    );
    let dir = tempdir().unwrap();
    let ca = fs::read(std::env::var("DS_DRIFT_CA").unwrap()).unwrap();
    let flag = std::path::PathBuf::from(std::env::var("DS_DRIFT_DROP_COMMIT").unwrap());
    let d = Desktop::open(dir.path(), ca);
    let dev = Endpoint::from_env("Development", "DEV");
    let staging = Endpoint::from_env("Staging", "STAGING");
    let dev_owner = d.owner_profile(&dev);
    let stage_owner = d.owner_profile(&staging);
    let l = d.capture_public(&dev, dev_owner);
    let seeded = catalog(&d, stage_owner);
    assert_eq!(seeded[2], "phone: absent");

    // 1. Compare and plan the seeded drift. Development is the reference.
    let r = d.capture_public(&staging, stage_owner);
    let k = (l.clone(), r);
    let diff = d.compare(&k);
    assert_eq!(
        diff["counts"],
        json!({"changed":2,"referenceOnly":1,"targetOnly":0,"uncertain":0})
    );
    let plan = d.plan(&k);
    let kinds: Vec<_> = plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        kinds,
        [
            "drop_check",
            "add_column",
            "build_replacement_index",
            "drop_index",
            "rename_index",
            "add_check",
            "validate_check"
        ]
    );
    assert_eq!(plan["destructiveSteps"], json!([1, 4]));
    assert_eq!(plan["transactionCount"], 2);
    assert_eq!(plan["omissionCount"], 0);

    // 2. A concurrent change after approval makes the plan stale before any DDL.
    let ready = d.approve(&k, &plan);
    execute(
        &d,
        stage_owner,
        "CREATE INDEX ds_stale_probe ON public.orders (id)",
    );
    let started = d.start(&k, &ready, json!([1, 4])).unwrap();
    let stale = d.poll(&k);
    println!(
        "DRIFT stale: phase {} message {}",
        stale["phase"], stale["message"]
    );
    assert_eq!(stale["phase"], "stale", "{stale}");
    assert!(stale["freshTarget"]["fingerprint"] != json!(null));
    assert_eq!(catalog(&d, stage_owner)[..4], seeded[..4]);
    let replanned = d.call(
        "migration_plan_page",
        &k,
        json!({"section":"steps","offset":0}),
    );
    assert_eq!(replanned["state"], "stale");
    assert_eq!(started["phase"], "running");
    execute(&d, stage_owner, "DROP INDEX public.ds_stale_probe");

    // 3. Apply the seeded drift with explicit destructive confirmation, then verify.
    let k = (l.clone(), d.capture_public(&staging, stage_owner));
    let plan = d.plan(&k);
    let ready = d.approve(&k, &plan);
    for refused in [json!([]), json!([1]), json!([4, 1])] {
        let e = d.start(&k, &ready, refused).unwrap_err();
        assert!(
            e.contains("Confirm each step that removes a target object"),
            "{e}"
        );
    }
    assert_eq!(d.status(&k)["phase"], "ready");
    let run = d.start(&k, &ready, json!([1, 4])).unwrap()["runId"].clone();
    let done = d.poll(&k);
    assert_eq!(done["phase"], "committed", "{done}");
    let after = catalog(&d, stage_owner);
    assert_eq!(after[0], format!("{DEV_CHECK} · validated true"));
    assert_eq!(after[1], DEV_INDEX);
    assert_eq!(after[2], "phone: text NULL");
    assert_eq!(after[3], seeded[3], "no table rewrite");
    assert_eq!(after[4], "leftover: 0");
    let verified = d.verify(&k, &run);
    assert_eq!(verified["verification"], "expected", "{verified}");
    let evidence = d.call(
        "migration_apply_evidence",
        &k,
        json!({"section":"steps","offset":0}),
    );
    assert!(
        evidence["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["matches"] == true),
        "{evidence}"
    );
    let fresh = verified["freshTarget"]["id"].as_str().unwrap().to_owned();
    let second = d.compare(&(l.clone(), fresh.clone()));
    assert_eq!(
        second["counts"],
        json!({"changed":0,"referenceOnly":0,"targetOnly":0,"uncertain":0})
    );
    assert_eq!(
        d.call(
            "migration_plan_page",
            &(l.clone(), fresh),
            json!({"section":"steps","offset":0})
        )["state"],
        "matching"
    );

    // 4. Return staging to its seeded definitions and lose the first COMMIT reply.
    execute(
        &d,
        stage_owner,
        "BEGIN; ALTER TABLE public.customers DROP COLUMN phone;
         ALTER TABLE public.orders DROP CONSTRAINT orders_status_check;
         ALTER TABLE public.orders ADD CONSTRAINT orders_status_check CHECK (status IN ('open', 'paid', 'shipped'));
         DROP INDEX public.orders_customer_lookup;
         CREATE INDEX orders_customer_lookup ON public.orders(customer_id); COMMIT;",
    );
    let reseeded = d.capture_public(&staging, stage_owner);
    let k = (l.clone(), reseeded);
    let plan = d.plan(&k);
    assert_eq!(plan["stepCount"], 7);
    let ready = d.approve(&k, &plan);
    fs::write(&flag, b"").unwrap();
    let run = d.start(&k, &ready, json!([1, 4])).unwrap()["runId"].clone();
    let lost = d.poll(&k);
    println!(
        "DRIFT lost reply: phase {} sqlstate {} message {}",
        lost["phase"], lost["sqlstate"], lost["message"]
    );
    assert_eq!(lost["phase"], "unknown", "{lost}");
    assert_eq!(lost["transactions"], json!(["unknown", "not_started"]));
    assert_eq!(lost["completedSteps"], 0, "nothing was acknowledged");
    assert!(lost["executedSteps"].as_u64().unwrap() > 0);
    assert!(!flag.exists(), "the relay dropped one COMMIT reply");
    // No automatic retry: the same approval returns the recorded run.
    assert_eq!(d.start(&k, &ready, json!([1, 4])).unwrap()["runId"], run);
    let observed = catalog(&d, stage_owner);
    assert_eq!(
        observed[0],
        format!("{DEV_CHECK} NOT VALID · validated false")
    );
    assert_eq!(observed[1], DEV_INDEX);
    let checked = d.verify(&k, &run);
    assert_eq!(checked["phase"], "unknown");
    assert_eq!(checked["verification"], "different", "{checked}");
    // The fresh session resolves the main COMMIT. Validation never started.
    assert_eq!(checked["transactions"], json!(["committed", "not_started"]));
    // The validation never ran. A fresh comparison proposes only it.
    let fresh = checked["freshTarget"]["id"].as_str().unwrap().to_owned();
    let k = (l.clone(), fresh);
    assert_eq!(
        d.compare(&k)["counts"],
        json!({"changed":1,"referenceOnly":0,"targetOnly":0,"uncertain":0})
    );
    let plan = d.plan(&k);
    assert_eq!(plan["steps"][0]["kind"], "validate_check");
    assert_eq!(plan["stepCount"], 1);
    assert_eq!(plan["transactionCount"], 1);
    assert_eq!(plan["destructiveSteps"], json!([]));
    let ready = d.approve(&k, &plan);
    let run = d.start(&k, &ready, json!([])).unwrap()["runId"].clone();
    assert_eq!(d.poll(&k)["phase"], "committed");
    let verified = d.verify(&k, &run);
    assert_eq!(verified["verification"], "expected");
    let fresh = verified["freshTarget"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        d.compare(&(l.clone(), fresh))["counts"],
        json!({"changed":0,"referenceOnly":0,"targetOnly":0,"uncertain":0})
    );

    // 4b. Return staging to its seeded definitions again and lose only the
    // validation COMMIT reply, under an operator-chosen statement bound.
    execute(
        &d,
        stage_owner,
        "BEGIN; ALTER TABLE public.customers DROP COLUMN phone;
         ALTER TABLE public.orders DROP CONSTRAINT orders_status_check;
         ALTER TABLE public.orders ADD CONSTRAINT orders_status_check CHECK (status IN ('open', 'paid', 'shipped'));
         DROP INDEX public.orders_customer_lookup;
         CREATE INDEX orders_customer_lookup ON public.orders(customer_id); COMMIT;",
    );
    let k = (l.clone(), d.capture_public(&staging, stage_owner));
    let plan = d.plan(&k);
    assert_eq!(plan["stepCount"], 7);
    assert_eq!(plan["transactionCount"], 2);
    let ready = d.approve(&k, &plan);
    fs::write(&flag, b"1").unwrap();
    let run = d.start_bound(&k, &ready, json!([1, 4]), "1min").unwrap()["runId"].clone();
    let lost = d.poll(&k);
    println!(
        "DRIFT lost validation reply: phase {} transactions {} message {}",
        lost["phase"], lost["transactions"], lost["message"]
    );
    assert_eq!(lost["phase"], "unknown", "{lost}");
    assert_eq!(lost["statementBound"], "1min");
    assert_eq!(lost["transactions"], json!(["committed", "unknown"]));
    assert_eq!(lost["executedSteps"], 7);
    let main = lost["completedSteps"].as_u64().unwrap();
    assert!(
        0 < main && main < 7,
        "only the main transaction was acknowledged"
    );
    assert!(
        lost["message"]
            .as_str()
            .unwrap()
            .starts_with("The first transaction committed."),
        "{lost}"
    );
    assert!(
        !flag.exists(),
        "the relay dropped the validation COMMIT reply"
    );
    assert_eq!(
        d.start_bound(&k, &ready, json!([1, 4]), "1min").unwrap()["runId"],
        run
    );
    assert_eq!(
        catalog(&d, stage_owner)[0],
        format!("{DEV_CHECK} · validated true")
    );
    let verified = d.verify(&k, &run);
    assert_eq!(verified["phase"], "unknown");
    assert_eq!(verified["verification"], "expected", "{verified}");
    assert_eq!(verified["transactions"], json!(["committed", "committed"]));
    let fresh = verified["freshTarget"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        d.compare(&(l.clone(), fresh))["counts"],
        json!({"changed":0,"referenceOnly":0,"targetOnly":0,"uncertain":0})
    );

    // 5. A CHECK validation that fails on existing rows.
    execute(
        &d,
        stage_owner,
        "BEGIN; ALTER TABLE public.orders DROP CONSTRAINT orders_status_check;
         ALTER TABLE public.orders ADD CONSTRAINT orders_status_check CHECK (status IN ('open', 'paid', 'shipped', 'refunded', 'void'));
         UPDATE public.orders SET status = 'void' WHERE id = (SELECT min(id) FROM public.orders); COMMIT;",
    );
    let k = (l.clone(), d.capture_public(&staging, stage_owner));
    let plan = d.plan(&k);
    assert_eq!(plan["destructiveSteps"], json!([1]));
    let ready = d.approve(&k, &plan);
    let run = d.start(&k, &ready, json!([1])).unwrap()["runId"].clone();
    let partial = d.poll(&k);
    println!(
        "DRIFT failed validation: phase {} sqlstate {} message {}",
        partial["phase"], partial["sqlstate"], partial["message"]
    );
    assert_eq!(partial["phase"], "partial", "{partial}");
    assert_eq!(partial["sqlstate"], "23514");
    assert!(partial["message"].as_str().unwrap().contains(
        "PostgreSQL reported: check constraint \"orders_status_check\" of relation \"orders\" is violated by some row."
    ));
    assert_eq!(
        catalog(&d, stage_owner)[0],
        format!("{DEV_CHECK} NOT VALID · validated false")
    );
    let checked = d.verify(&k, &run);
    assert_eq!(checked["phase"], "partial");
    assert_eq!(checked["verification"], "different");
    // Recovery: correct the row, capture again and validate only.
    execute(
        &d,
        stage_owner,
        "UPDATE public.orders SET status = 'open' WHERE status = 'void'",
    );
    let k = (l.clone(), d.capture_public(&staging, stage_owner));
    let plan = d.plan(&k);
    assert_eq!(plan["steps"][0]["kind"], "validate_check");
    assert_eq!(plan["stepCount"], 1);
    let ready = d.approve(&k, &plan);
    let run = d.start(&k, &ready, json!([])).unwrap()["runId"].clone();
    assert_eq!(d.poll(&k)["phase"], "committed");
    assert_eq!(d.verify(&k, &run)["verification"], "expected");
    let fresh = d.status(&k)["freshTarget"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        d.compare(&(l, fresh))["counts"],
        json!({"changed":0,"referenceOnly":0,"targetOnly":0,"uncertain":0})
    );
    let last = catalog(&d, stage_owner);
    assert_eq!(last[0], format!("{DEV_CHECK} · validated true"));
    println!("DRIFT complete");
}
