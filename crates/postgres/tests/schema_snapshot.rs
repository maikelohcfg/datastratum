//! Public driver entry point on the project-owned PostgreSQL development fixture.
#![cfg(feature = "fixtures")]

#[path = "support/table_fixture.rs"]
mod table_fixture;
use datastratum_core::{SnapshotCoverage, SnapshotKeyKind};
use datastratum_postgres::{
    TransactionStatus,
    snapshot::{self, CapturedSchema, SnapshotError},
};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use table_fixture::{rows, session, with_schema};

fn canonical(capture: &CapturedSchema) -> String {
    // Captures that record CHECK, UNIQUE and EXCLUDE constraints say so in the digest.
    assert!(capture.content.table_constraints);
    let mut data = definitions(capture);
    data["tableConstraints"] = json!(true);
    data.sort_all_objects();
    serde_json::to_string(&data).unwrap()
}

/// The captured definitions without the constraint flag, in the form approved before it existed.
fn definitions(capture: &CapturedSchema) -> Json {
    let tables: Vec<_> = capture.content.tables.iter().map(|t| json!({
        "name": t.name, "columns": t.columns.iter().map(|c|json!([c.name,c.native_type,c.nullable,c.default_expression])).collect::<Vec<_>>(),
        "keys": t.keys.iter().map(|k|json!([k.name,match k.kind {
            SnapshotKeyKind::Primary => "Primary key", SnapshotKeyKind::Foreign => "Foreign key", SnapshotKeyKind::Check => "Check constraint",
            SnapshotKeyKind::Unique => "Unique constraint", SnapshotKeyKind::Exclusion => "Exclusion constraint",
            SnapshotKeyKind::NotNull => "Not-null constraint",
        },k.definition])).collect::<Vec<_>>(),
        "indexes":t.indexes.iter().map(|i|json!([i.name,i.definition])).collect::<Vec<_>>(),
    })).collect();
    let mut data: Json = json!({"formatVersion":1, "schema":capture.content.schema, "tables":tables,
        "coverage": if capture.content.coverage==SnapshotCoverage::Limited {"Limited"} else {"Captured scope"}});
    data.sort_all_objects();
    data
}

fn matches_design(capture: &CapturedSchema, expected: &str) {
    let canonical = canonical(capture);
    let hash = |bytes: &str| format!("{:x}", Sha256::digest(bytes.as_bytes()));
    assert_eq!(hash(&canonical), capture.fingerprint);
    // Each parallel test has a disposable schema. Normalize only that name to
    // compare the actual captured PostgreSQL definitions to the approved fixture.
    let approved = serde_json::to_string(&definitions(capture)).unwrap();
    assert_eq!(
        hash(&approved.replace(&capture.content.schema, "dispatch")),
        expected
    );
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn real_catalog_matches_all_three_approved_hashes_and_retains_original_definitions() {
    with_schema(check_design).await;
}

async fn check_design(schema: String) {
    let mut owner = session().await;
    for sql in [
        "CREATE TABLE SCHEMA.orders (id bigint PRIMARY KEY)",
        r#"CREATE TABLE SCHEMA."Order Lines" ("Order ID" bigint NOT NULL REFERENCES SCHEMA.orders(id), "Line No" smallint NOT NULL, quantity integer NOT NULL DEFAULT 1, "Unit Price" numeric(18,2) NOT NULL DEFAULT 0.00, PRIMARY KEY ("Order ID","Line No"))"#,
        r#"CREATE INDEX "Line price lookup" ON SCHEMA."Order Lines" ("Order ID","Unit Price" DESC)"#,
        r#"CREATE TABLE SCHEMA.shipments (id bigint PRIMARY KEY, order_id bigint, line_no smallint, FOREIGN KEY (order_id,line_no) REFERENCES SCHEMA."Order Lines" ("Order ID","Line No"))"#,
        "GRANT USAGE ON SCHEMA SCHEMA_NAME TO ds_reader,ds_writer",
        "GRANT SELECT ON ALL TABLES IN SCHEMA SCHEMA_NAME TO ds_reader",
        "GRANT SELECT ON SCHEMA.shipments TO ds_writer",
    ] {
        rows(
            &mut owner,
            &sql.replace("SCHEMA.", &format!("{schema}."))
                .replace("SCHEMA_NAME", &schema),
        )
        .await;
    }
    let mut reader = session().await;
    let mut limited = session().await;
    rows(&mut reader, "SET ROLE ds_reader").await;
    rows(&mut limited, "SET ROLE ds_writer").await;
    rows(&mut reader, "SET quote_all_identifiers=on").await;
    let baseline = snapshot::capture(&mut reader, &schema).await.unwrap();
    assert_eq!(baseline.database, "datastratum_fixture");
    assert_eq!(baseline.role, "ds_reader");
    assert!(baseline.database_oid > 0 && baseline.schema_oid > 0);
    matches_design(
        &baseline,
        "180e9df234e7e4a24bb0a5a0fd54f655fd212fcb4a9680d422bd76b902f41571",
    );
    let repeated = snapshot::capture(&mut reader, &schema).await.unwrap();
    assert_eq!(repeated.fingerprint, baseline.fingerprint);
    assert_eq!(reader.transaction_status(), TransactionStatus::Idle);
    assert_eq!(
        rows(&mut reader, "SHOW quote_all_identifiers").await[0][0],
        datastratum_core::Value::Text("on".into())
    );
    let restricted = snapshot::capture(&mut limited, &schema).await.unwrap();
    matches_design(
        &restricted,
        "f25d842cd80b65839784c9dbd01c619d591fc6eb6379a3272c4d1aa30e2c296e",
    );
    assert!(!canonical(&restricted).contains("Order Lines"));
    rows(
        &mut owner,
        &format!(r#"ALTER TABLE {schema}."Order Lines" ALTER COLUMN quantity SET DEFAULT 2"#),
    )
    .await;
    let changed = snapshot::capture(&mut reader, &schema).await.unwrap();
    matches_design(
        &changed,
        "c5d226660a6d4b3d18dbf96170f982a72d7e831ef0a8717d5705c8c41838cdc4",
    );
    assert_eq!(
        baseline.content.tables[0].columns[2]
            .default_expression
            .as_deref(),
        Some("1")
    );
    let restricted_again = snapshot::capture(&mut limited, &schema).await.unwrap();
    assert_eq!(restricted.fingerprint, restricted_again.fingerprint);
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn denies_schema_without_usage_and_only_observes_supported_visible_relations() {
    with_schema(check_visibility).await;
}
async fn check_visibility(schema: String) {
    let mut owner = session().await;
    let mut limited = session().await;
    rows(&mut limited, "SET ROLE ds_reader").await;
    assert!(matches!(
        snapshot::capture(&mut limited, &schema).await,
        Err(SnapshotError::Unavailable)
    ));
    assert_eq!(limited.transaction_status(), TransactionStatus::Unknown);
    for sql in [
        "CREATE TABLE SCHEMA.only_column_grant (a bigint,b bigint)",
        "CREATE TABLE SCHEMA.parent (p int) PARTITION BY RANGE (p)",
        "CREATE TABLE SCHEMA.child PARTITION OF SCHEMA.parent FOR VALUES FROM(1) TO(10)",
        "CREATE VIEW SCHEMA.derived AS SELECT 1",
        "GRANT USAGE ON SCHEMA SCHEMA_NAME TO ds_reader",
        "GRANT SELECT(a) ON SCHEMA.only_column_grant TO ds_reader",
        "GRANT SELECT ON SCHEMA.child,SCHEMA.parent,SCHEMA.derived TO ds_reader",
    ] {
        rows(
            &mut owner,
            &sql.replace("SCHEMA.", &format!("{schema}."))
                .replace("SCHEMA_NAME", &schema),
        )
        .await;
    }
    let mut limited = session().await;
    rows(&mut limited, "SET ROLE ds_reader").await;
    let empty = snapshot::capture(&mut limited, &schema).await.unwrap();
    assert!(empty.content.tables.is_empty());
    assert_eq!(empty.content.coverage, SnapshotCoverage::Limited);
    assert!(!canonical(&empty).contains("only_column_grant"));
    rows(
        &mut owner,
        &format!("DROP TABLE {schema}.only_column_grant"),
    )
    .await;
    let all = snapshot::capture(&mut limited, &schema).await.unwrap();
    assert!(all.content.tables.is_empty());
    assert_eq!(all.content.coverage, SnapshotCoverage::CapturedScope);
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn oversized_native_definition_and_competing_ddl_return_no_partial_capture() {
    with_schema(check_limits_and_ddl).await;
}
async fn check_limits_and_ddl(schema: String) {
    let mut owner = session().await;
    let mut observed = session().await;
    rows(
        &mut owner,
        &format!("CREATE TABLE {schema}.items(id bigint PRIMARY KEY)"),
    )
    .await;
    let baseline = snapshot::capture(&mut observed, &schema).await.unwrap();
    rows(&mut owner, "BEGIN").await;
    rows(
        &mut owner,
        &format!("LOCK TABLE {schema}.items IN ACCESS EXCLUSIVE MODE"),
    )
    .await;
    let err = snapshot::capture(&mut observed, &schema).await.unwrap_err();
    assert_eq!(err.sqlstate(), Some("55P03"), "{err:?}");
    rows(&mut owner, "ROLLBACK").await;
    assert_eq!(observed.transaction_status(), TransactionStatus::Unknown);
    let mut fresh = session().await;
    assert_eq!(
        snapshot::capture(&mut fresh, &schema)
            .await
            .unwrap()
            .fingerprint,
        baseline.fingerprint
    );
    rows(
        &mut owner,
        &format!(
            "ALTER TABLE {schema}.items ADD COLUMN large text DEFAULT '{}'",
            "x".repeat(65_537)
        ),
    )
    .await;
    assert!(matches!(
        snapshot::capture(&mut fresh, &schema).await,
        Err(SnapshotError::Limit)
    ));
    assert_eq!(fresh.transaction_status(), TransactionStatus::Unknown);
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn exact_table_and_definition_budgets_accept_the_boundary_and_reject_one_more() {
    with_schema(check_table_budget).await;
    with_schema(check_entry_budget).await;
}
async fn check_table_budget(schema: String) {
    let mut owner = session().await;
    rows(&mut owner,&format!("DO $$BEGIN FOR n IN 1..500 LOOP EXECUTE format('CREATE TABLE {schema}.t%s ()',n); END LOOP; END$$")).await;
    let mut observed = session().await;
    assert_eq!(
        snapshot::capture(&mut observed, &schema)
            .await
            .unwrap()
            .content
            .tables
            .len(),
        500
    );
    rows(&mut owner, &format!("CREATE TABLE {schema}.extra ()")).await;
    assert!(matches!(
        snapshot::capture(&mut observed, &schema).await,
        Err(SnapshotError::Limit)
    ));
}
async fn check_entry_budget(schema: String) {
    let mut owner = session().await;
    let columns = (0..1000)
        .map(|i| format!("a{i} int"))
        .collect::<Vec<_>>()
        .join(",");
    for i in 0..10 {
        rows(
            &mut owner,
            &format!("CREATE TABLE {schema}.t{i}({columns})"),
        )
        .await;
    }
    let mut observed = session().await;
    let full = snapshot::capture(&mut observed, &schema).await.unwrap();
    assert_eq!(
        full.content
            .tables
            .iter()
            .map(|t| t.columns.len())
            .sum::<usize>(),
        10_000
    );
    rows(
        &mut owner,
        &format!("ALTER TABLE {schema}.t0 ADD COLUMN extra int"),
    )
    .await;
    assert!(matches!(
        snapshot::capture(&mut observed, &schema).await,
        Err(SnapshotError::Limit)
    ));
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn native_strings_individually_within_limits_cannot_exceed_the_whole_budget() {
    with_schema(check_encoded_size).await;
}
async fn check_encoded_size(schema: String) {
    let mut owner = session().await;
    rows(&mut owner,&format!("DO $$BEGIN EXECUTE (SELECT 'CREATE TABLE {schema}.sized(' ||
      string_agg(format('c%s text DEFAULT %L',n,repeat('x',50000)),',') || ')' FROM generate_series(1,170) n); END$$")).await;
    let mut observed = session().await;
    assert!(matches!(
        snapshot::capture(&mut observed, &schema).await,
        Err(SnapshotError::Limit)
    ));
    for n in [169, 170] {
        rows(
            &mut owner,
            &format!("ALTER TABLE {schema}.sized DROP COLUMN c{n}"),
        )
        .await;
    }
    // 168 × 50,000 input bytes alone still exceeds the 8 MiB serialized cap.
    let mut observed = session().await;
    assert!(matches!(
        snapshot::capture(&mut observed, &schema).await,
        Err(SnapshotError::Limit)
    ));
    rows(
        &mut owner,
        &format!("ALTER TABLE {schema}.sized DROP COLUMN c168"),
    )
    .await;
    let mut observed = session().await;
    assert_eq!(
        snapshot::capture(&mut observed, &schema)
            .await
            .unwrap()
            .content
            .tables[0]
            .columns
            .len(),
        167
    );
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn cancellation_retires_only_the_dedicated_session_and_leaves_no_open_transaction() {
    with_schema(check_cancellation).await;
}
async fn check_cancellation(schema: String) {
    use futures_util::FutureExt;
    let mut observer = session().await;
    let mut interrupted = session().await;
    let id = rows(&mut interrupted, "SELECT pg_backend_pid()::text").await;
    let [datastratum_core::Value::Text(pid)] = id[0].as_slice() else {
        panic!("missing session identity")
    };
    {
        let mut capture = Box::pin(snapshot::capture(&mut interrupted, &schema));
        assert!(capture.as_mut().now_or_never().is_none());
    }
    assert_eq!(interrupted.transaction_status(), TransactionStatus::Unknown);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if rows(
                &mut observer,
                &format!("SELECT 1 FROM pg_stat_activity WHERE pid={pid}"),
            )
            .await
            .is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(snapshot::capture(&mut observer, &schema).await.is_ok());
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn cross_schema_foreign_keys_hide_targets_without_schema_usage_or_table_select() {
    with_schema(|schema| async move {
        with_schema(move |reference| check_external_reference(schema, reference)).await;
    })
    .await;
}
async fn check_external_reference(schema: String, reference: String) {
    let mut owner = session().await;
    for q in [
        format!("CREATE TABLE {reference}.private_target (id bigint PRIMARY KEY)"),
        format!(
            "CREATE TABLE {schema}.source (id bigint REFERENCES {reference}.private_target(id))"
        ),
        format!("GRANT USAGE ON SCHEMA {schema} TO ds_reader"),
        format!("GRANT SELECT ON {schema}.source,{reference}.private_target TO ds_reader"),
    ] {
        rows(&mut owner, &q).await;
    }
    let mut observer = session().await;
    rows(&mut observer, "SET ROLE ds_reader").await;
    let denied = snapshot::capture(&mut observer, &schema).await.unwrap();
    assert_eq!(denied.content.coverage, SnapshotCoverage::Limited);
    assert!(
        !canonical(&denied).contains(&reference) && !canonical(&denied).contains("private_target")
    );
    rows(
        &mut owner,
        &format!("GRANT USAGE ON SCHEMA {reference} TO ds_reader"),
    )
    .await;
    let allowed = snapshot::capture(&mut observer, &schema).await.unwrap();
    assert_eq!(allowed.content.coverage, SnapshotCoverage::CapturedScope);
    assert!(
        allowed.content.tables[0].keys[0]
            .definition
            .as_ref()
            .unwrap()
            .contains("private_target")
    );
    rows(
        &mut owner,
        &format!("REVOKE SELECT ON {reference}.private_target FROM ds_reader"),
    )
    .await;
    assert_eq!(
        snapshot::capture(&mut observer, &schema)
            .await
            .unwrap()
            .fingerprint,
        denied.fingerprint
    );
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn schema_picker_pages_granted_empty_schemas_on_the_original_catalog_session() {
    with_schema(check_picker).await;
}
async fn check_picker(schema: String) {
    let mut catalog = session().await;
    rows(&mut catalog, "BEGIN").await;
    let seed = format!("{schema} \"test");
    let q = format!(
        "DO $$DECLARE s text; BEGIN
           FOR n IN 0..44 LOOP
             s:='{seed}' || lpad(n::text,2,'0');
             EXECUTE format('CREATE SCHEMA %I',s);
             IF n<43 THEN EXECUTE format('GRANT USAGE ON SCHEMA %I TO ds_reader',s); END IF;
           END LOOP;
         END$$"
    );
    rows(&mut catalog, &q).await;
    rows(&mut catalog, "SET LOCAL ROLE ds_reader").await;
    let first = snapshot::schemas(&mut catalog, Some(&seed)).await.unwrap();
    let expected = (0..43).map(|n| format!("{seed}{n:02}")).collect::<Vec<_>>();
    assert_eq!(first, expected[..41]);
    let next = snapshot::schemas(&mut catalog, Some(&first[39]))
        .await
        .unwrap();
    assert_eq!(
        next.iter()
            .filter(|n| n.starts_with(&seed))
            .collect::<Vec<_>>(),
        expected[40..].iter().collect::<Vec<_>>()
    );
    assert!(
        next.iter()
            .all(|n| !n.starts_with("pg_") && n != "information_schema")
    );
    assert_eq!(catalog.transaction_status(), TransactionStatus::Active);
    rows(&mut catalog, "ROLLBACK").await;
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn generated_columns_and_domains_keep_their_native_semantics_across_oid_changes() {
    with_schema(check_generation).await;
}
async fn check_generation(schema: String) {
    let mut owner = session().await;
    rows(
        &mut owner,
        &format!("CREATE DOMAIN {schema}.code AS text NOT NULL"),
    )
    .await;
    let ddl = format!(
        "CREATE TABLE {schema}.items (id bigint GENERATED ALWAYS AS IDENTITY, qty integer,
                          calc integer GENERATED ALWAYS AS(qty+1) STORED, label {schema}.code)"
    );
    rows(&mut owner, &ddl).await;
    let mut observer = session().await;
    let first = snapshot::capture(&mut observer, &schema).await.unwrap();
    let columns = &first.content.tables[0].columns;
    assert_eq!(
        columns[0].default_expression.as_deref(),
        Some("GENERATED ALWAYS AS IDENTITY")
    );
    let generated = columns[2].default_expression.as_ref().unwrap();
    assert!(generated.starts_with("GENERATED ALWAYS AS (") && generated.ends_with(") STORED"));
    assert_eq!(columns[3].native_type, format!("{schema}.code"));
    assert!(!columns[3].nullable);
    rows(&mut owner, &format!("DROP TABLE {schema}.items")).await;
    rows(&mut owner, &ddl).await;
    assert_eq!(
        snapshot::capture(&mut observer, &schema)
            .await
            .unwrap()
            .fingerprint,
        first.fingerprint
    );
    rows(
        &mut owner,
        &format!("ALTER TABLE {schema}.items ALTER COLUMN id SET GENERATED BY DEFAULT"),
    )
    .await;
    let changed = snapshot::capture(&mut observer, &schema).await.unwrap();
    assert_ne!(changed.fingerprint, first.fingerprint);
    assert_eq!(
        changed.content.tables[0].columns[0]
            .default_expression
            .as_deref(),
        Some("GENERATED BY DEFAULT AS IDENTITY")
    );
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn domain_ancestry_controls_nullability_and_snapshot_fingerprints() {
    with_schema(check_domain_ancestry).await;
}

async fn check_domain_ancestry(schema: String) {
    let mut owner = session().await;
    for sql in [
        format!("CREATE DOMAIN {schema}.root_type AS text NOT NULL"),
        format!("CREATE DOMAIN {schema}.middle_type AS {schema}.root_type"),
        format!("CREATE DOMAIN {schema}.leaf_type AS {schema}.middle_type"),
        format!(
            "CREATE TABLE {schema}.items (leaf {schema}.leaf_type, required {schema}.leaf_type NOT NULL)"
        ),
    ] {
        rows(&mut owner, &sql).await;
    }
    let mut reader = session().await;
    let first = snapshot::capture(&mut reader, &schema).await.unwrap();
    let columns = &first.content.tables[0].columns;
    assert_eq!(columns[0].native_type, format!("{schema}.leaf_type"));
    assert!(!columns[0].nullable && !columns[1].nullable);
    rows(
        &mut owner,
        &format!("ALTER DOMAIN {schema}.root_type DROP NOT NULL"),
    )
    .await;
    let changed = snapshot::capture(&mut reader, &schema).await.unwrap();
    let columns = &changed.content.tables[0].columns;
    assert!(columns[0].nullable && !columns[1].nullable);
    assert_ne!(first.fingerprint, changed.fingerprint);
    rows(
        &mut owner,
        &format!("ALTER DOMAIN {schema}.root_type SET NOT NULL"),
    )
    .await;
    let restored = snapshot::capture(&mut reader, &schema).await.unwrap();
    assert_eq!(first.fingerprint, restored.fingerprint);
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn domain_traversal_limit_applies_only_to_observed_column_types() {
    with_schema(check_domain_depth).await;
}

async fn check_domain_depth(schema: String) {
    let mut owner = session().await;
    rows(
        &mut owner,
        &format!(
            "DO $$DECLARE prev text := 'text'; BEGIN
        FOR n IN 1..65 LOOP
          EXECUTE format('CREATE DOMAIN {schema}.d%s AS %s',n,prev);
          prev := format('{schema}.d%s',n);
        END LOOP;
      END$$"
        ),
    )
    .await;
    rows(
        &mut owner,
        &format!("CREATE TABLE {schema}.items (edge {schema}.d64)"),
    )
    .await;
    let mut reader = session().await;
    let captured = snapshot::capture(&mut reader, &schema).await.unwrap();
    assert!(captured.content.tables[0].columns[0].nullable);
    rows(
        &mut owner,
        &format!("ALTER TABLE {schema}.items ADD COLUMN deep {schema}.d65"),
    )
    .await;
    assert!(matches!(
        snapshot::capture(&mut reader, &schema).await,
        Err(SnapshotError::Limit)
    ));
}

#[tokio::test]
#[ignore = "requires the local development PostgreSQL fixture"]
async fn unvalidated_not_null_is_captured_as_nullable_with_its_constraint() {
    with_schema(check_unvalidated_not_null).await;
}
async fn check_unvalidated_not_null(schema: String) {
    let mut owner = session().await;
    let version = match &rows(&mut owner, "SHOW server_version_num").await[0][0] {
        datastratum_core::Value::Text(text) => text.parse::<u32>().unwrap(),
        _ => panic!("server version type"),
    };
    rows(
        &mut owner,
        &format!("CREATE TABLE {schema}.pending (id int PRIMARY KEY, v int, w int NOT NULL)"),
    )
    .await;
    rows(
        &mut owner,
        &format!("INSERT INTO {schema}.pending VALUES (1,NULL,1),(2,5,2)"),
    )
    .await;
    // PostgreSQL 18 sets attnotnull for a NOT VALID constraint even though row 1 holds NULL.
    let unvalidated = version >= 180000;
    if unvalidated {
        rows(
            &mut owner,
            &format!("ALTER TABLE {schema}.pending ADD CONSTRAINT v_present NOT NULL v NOT VALID"),
        )
        .await;
    }
    let capture = snapshot::capture(&mut owner, &schema).await.unwrap();
    let table = &capture.content.tables[0];
    let nullable: Vec<_> = table.columns.iter().map(|c| c.nullable).collect();
    assert_eq!(nullable, [false, true, false]);
    let pending: Vec<_> = table
        .keys
        .iter()
        .filter(|k| k.kind == SnapshotKeyKind::NotNull)
        .map(|k| (k.name.as_str(), k.definition.as_deref().unwrap()))
        .collect();
    if unvalidated {
        assert_eq!(pending, [("v_present", "NOT NULL v NOT VALID")]);
    } else {
        assert!(pending.is_empty());
    }

    let designed = datastratum_postgres::designer::capture(&mut owner, &schema, "pending")
        .await
        .unwrap();
    let nullable: Vec<_> = designed.columns.iter().map(|c| c.nullable).collect();
    assert_eq!(nullable, [false, true, false]);
    let column = |name: &str| {
        designed
            .definitions
            .iter()
            .find(|d| d.kind == "column" && d.name == name)
            .unwrap()
            .definition
            .clone()
    };
    assert_eq!(
        column("v"),
        if unvalidated {
            "integer NOT NULL NOT VALID"
        } else {
            "integer"
        }
    );
    assert_eq!(column("w"), "integer NOT NULL");
}
