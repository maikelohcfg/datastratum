use datastratum_core::HistoryStatementKind as Kind;
use datastratum_sql_text::{MAX_HISTORY_TEMPLATE_BYTES, Scope, history_template, plan};

fn project(sql: &str) -> (Kind, Option<String>) {
    let statements = plan(sql, 0, 0, Scope::All).expect("valid fixture SQL");
    assert_eq!(statements.len(), 1);
    history_template(&statements[0])
}

#[track_caller]
fn template(sql: &str) -> String {
    project(sql).1.expect("eligible fixture SQL")
}

fn keys(sql: &str) -> Vec<String> {
    plan(sql, 0, 0, Scope::All).unwrap()[0]
        .parameters()
        .to_vec()
}

#[test]
fn masks_every_scalar_and_comment_with_fresh_keys_and_preserves_casts() {
    let sql = r#"/* hidden-head */ SELECT :history_value_2::text, $12::bigint,
        'hidden''plain', E'hidden\\escape', $private$hidden dollar$private$,
        'hidden a' -- hidden continued
        'hidden b', U&'hidden\0041' UESCAPE '\', 12345, - /* hidden sign */ 23.761,
        TRUE, false, NULL::uuid, :history_value_2, :Existing, $12 -- hidden tail"#;
    let draft = template(sql);
    for hidden in [
        "hidden", "private", "12345", "23.761", "0041", "\n", "/*", "--", "'",
    ] {
        assert!(
            !draft.contains(hidden),
            "{hidden:?} stayed in normalized draft"
        );
    }
    assert_eq!(
        keys(&draft),
        [
            ":history_value_2",
            "$12",
            ":history_value_1",
            ":history_value_3",
            ":history_value_4",
            ":history_value_5",
            ":history_value_6",
            ":history_value_7",
            ":history_value_8",
            ":history_value_9",
            ":history_value_10",
            ":history_value_11",
            ":Existing",
        ]
    );
    assert!(draft.contains(":history_value_7::pg_catalog.int4"));
    assert!(draft.contains(":history_value_8::pg_catalog.numeric"));
    assert!(draft.contains(":history_value_11::uuid"));
    assert_eq!(draft.matches("$12").count(), 2);
    assert_eq!(draft.matches(":history_value_2").count(), 2);
}

#[test]
fn classifies_the_outer_action_and_redacts_all_nested_commands() {
    for (sql, kind) in [
        (
            "SELECT value FROM (VALUES ('hidden_inner')) AS t(value)",
            Kind::Select,
        ),
        ("(VALUES ('hidden_inner'))", Kind::Values),
        (
            "WITH t AS (VALUES ('hidden_inner')) SELECT * FROM t",
            Kind::Select,
        ),
        (
            "WITH t AS (SELECT 'hidden_inner') VALUES ('hidden_outer')",
            Kind::Values,
        ),
        (
            "WITH t AS (DELETE FROM receipts WHERE label = 'hidden_inner' RETURNING id) INSERT INTO archive (id) SELECT id FROM t",
            Kind::Insert,
        ),
        (
            "WITH t AS (VALUES ('hidden_inner')) UPDATE receipts SET label = 'hidden_outer' FROM t",
            Kind::Update,
        ),
        (
            "WITH t AS (VALUES ('hidden_inner')) DELETE FROM receipts WHERE label = 'hidden_outer' RETURNING id",
            Kind::Delete,
        ),
        (
            "MERGE INTO receipts r USING edits e ON r.id = e.id WHEN MATCHED THEN UPDATE SET label = 'hidden_outer'",
            Kind::Merge,
        ),
    ] {
        let (got, draft) = project(sql);
        assert_eq!(got, kind);
        assert!(!draft.expect("eligible DML").contains("hidden"));
    }
    for sql in [
        "ALTER ROLE fixture_reader PASSWORD 'hidden'",
        "BEGIN",
        "EXPLAIN SELECT 'hidden'",
        "PREPARE s AS SELECT 'hidden'",
        "SET application_name TO 'hidden'",
        "COPY (SELECT 'hidden') TO '/tmp/hidden'",
        "DO $$ BEGIN NULL; END $$",
    ] {
        assert_eq!(project(sql), (Kind::Other, None));
    }
}

#[test]
fn preserves_identifier_boundaries_predicates_and_native_parameter_identity() {
    let full = r#"SELECT 'previous';
      /* 🌞 */ SELECT "Málaga Sales".id/* discard */, :p::uuid, $7, :p
        FROM "Málaga Sales" WHERE is_ready IS NOT TRUE AND receipt IS NULL
          AND receipt IS DISTINCT FROM NULL AND other IS FALSE AND enabled = FALSE;
      SELECT 'following';"#;
    let selected = plan(full, 0, 0, Scope::All).unwrap();
    let (kind, draft) = history_template(&selected[1]);
    let draft = draft.unwrap();
    assert_eq!(kind, Kind::Select);
    assert!(draft.contains(r#""Málaga Sales".id"#));
    assert!(draft.contains("IS NOT TRUE"));
    assert!(draft.contains("receipt IS NULL"));
    assert!(draft.contains("IS DISTINCT FROM :history_value_1"));
    assert!(draft.contains("other IS FALSE"));
    assert!(draft.contains("enabled = :history_value_2::pg_catalog.bool"));
    assert_eq!(
        keys(&draft),
        [":p", "$7", ":history_value_1", ":history_value_2"]
    );
    for hidden in ["🌞", "previous", "following", "discard"] {
        assert!(!draft.contains(hidden));
    }
    assert_eq!(
        template("SELECT qty - /* words */ - qty FROM receipts"),
        "SELECT qty - - qty FROM receipts"
    );
}

#[test]
fn preserves_known_native_types_and_withholds_ambiguous_or_sensitive_contexts() {
    let draft = template(
        "SELECT DATE '2003-12-31', TIMESTAMP WITH TIME ZONE '2003-12-31 UTC', INTERVAL '17 days', CAST('fixture' AS uuid)",
    );
    for ty in [
        "::date",
        "::pg_catalog.timestamptz",
        "::pg_catalog.interval",
        "AS uuid",
    ] {
        assert!(draft.contains(ty));
    }
    for hidden in ["2003", "17 days", "fixture"] {
        assert!(!draft.contains(hidden));
    }
    for sql in [
        "SELECT 42 ORDER BY (1)",
        "SELECT n, count(*) FROM receipts GROUP BY (1)",
        "SELECT DISTINCT ON (1) n FROM receipts",
        "SELECT CAST(1 AS numeric(18,2))",
        "SELECT interval '17 days' DAY",
        "SELECT B'1010'",
        "SELECT X'4142'",
        "SELECT secret_key FROM receipts",
        "UPDATE receipts SET password = 'private'",
        "SELECT set_config('application_name', 'private', false)",
        "SELECT pg_terminate_backend(pg_backend_pid())",
        "SELECT fixture_app_rollup(:p::int)",
        "SELECT * FROM public.fixture_app_rollup(:p::int)",
        "SELECT public.count(*) FROM receipts",
        r#"SELECT 'private' AS "private data: /notes""#,
        r#"SELECT 'private phrase' AS "private phrase""#,
        "SELECT :password::text",
        "SELECT 1 INTO TEMP captured",
        "WITH x AS (SELECT 1 INTO captured) SELECT * FROM x",
        "SELECT NULL IS NULL",
        "SELECT pg_typeof('private')",
        "SELECT ROW('private')",
    ] {
        assert!(project(sql).1.is_none(), "expected metadata-only for {sql}");
    }
}

#[test]
fn visual_example_round_trips_without_altering_ordinary_dispatch() {
    let sql = "SELECT order_id, status FROM public.orders WHERE customer_id = :customer_id AND status = 'shipped' ORDER BY order_id DESC LIMIT 50";
    let statements = plan(sql, 0, 0, Scope::All).unwrap();
    let statement = &statements[0];
    let wire = statement.sql().to_owned();
    assert_eq!(
        history_template(statement).1.as_deref(),
        Some(
            "SELECT order_id, status FROM public.orders WHERE customer_id = :customer_id AND status = :history_value_1 ORDER BY order_id DESC LIMIT :history_value_2::pg_catalog.int4"
        )
    );
    assert_eq!(statement.source_sql(), sql);
    assert_eq!(statement.sql(), wire);
    assert_eq!(statement.parameters(), [":customer_id"]);
}

#[test]
fn handles_signed_types_and_disambiguates_native_array_and_document_syntax() {
    let draft = template(
        "VALUES (-2147483648), (2147483648), (-9223372036854775808), (9223372036854775808), (0x7fff_ffff), (1e4)",
    );
    for (i, ty) in ["int4", "int8", "int8", "numeric", "int4", "numeric"]
        .iter()
        .enumerate()
    {
        assert!(draft.contains(&format!(":history_value_{}::pg_catalog.{ty}", i + 1)));
    }
    let draft = template("SELECT (ARRAY[11,22,33])[1:2], JSON_OBJECT('key'::text: :value::text)");
    assert_eq!(
        keys(&draft),
        [
            ":history_value_1",
            ":history_value_2",
            ":history_value_3",
            ":history_value_4",
            ":history_value_5",
            ":history_value_6",
            ":value"
        ]
    );
    assert!(!draft.contains("'key'"));
    for sql in [
        "SELECT pg_typeof('data'::text)",
        "SELECT ((NULL)::text) IS NULL",
        "SELECT length(CAST('data' AS text))",
    ] {
        assert!(project(sql).1.is_some());
    }
}

#[test]
fn obeys_byte_and_parameter_budgets_without_returning_partial_statements() {
    let many = (0..129).map(|_| "'private'").collect::<Vec<_>>().join(", ");
    assert_eq!(project(&format!("SELECT {many}")), (Kind::Select, None));
    let fields = ["column_with_a_long_but_ordinary_name"; 500].join(", ");
    assert!(fields.len() > MAX_HISTORY_TEMPLATE_BYTES);
    assert_eq!(
        project(&format!("SELECT {fields} FROM receipts")),
        (Kind::Select, None)
    );
    let scalar = format!("SELECT '{}'", "a".repeat(MAX_HISTORY_TEMPLATE_BYTES + 1));
    assert_eq!(template(&scalar), "SELECT :history_value_1");
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn rebound_templates_preserve_postgres_values_native_types_and_dml_targets() {
    use std::env;
    use tokio_postgres::{Config, NoTls};

    assert_eq!(env::var("PGHOST").as_deref(), Ok("127.0.0.1"));
    assert_eq!(env::var("PGDATABASE").as_deref(), Ok("datastratum_fixture"));
    assert_eq!(env::var("PGUSER").as_deref(), Ok("ds_fixture"));
    let (client, connection) = Config::new()
        .host("127.0.0.1")
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname("datastratum_fixture")
        .user("ds_fixture")
        .password(env::var("PGPASSWORD").unwrap())
        .connect(NoTls)
        .await
        .unwrap();
    let worker = tokio::spawn(connection);
    let fixture = client.query_one(
        "SELECT target, current_setting('server_version_num')::int, current_setting('standard_conforming_strings')::bool, current_setting('client_encoding') FROM ds_fixture_control.identity", &[]
    ).await.unwrap();
    assert_eq!(fixture.get::<_, String>(0), "development");
    datastratum_sql_text::validate_dialect(
        fixture.get::<_, i32>(1) as u32 / 10_000,
        fixture.get(2),
        fixture.get(3),
    )
    .unwrap();
    let original = "WITH d AS (
        SELECT -2147483648 AS i, -9223372036854775808 AS b, 9223372036854775808 AS n,
               19.752 AS amount, DATE '2025-07-17' AS day, TRUE AS ready, NULL::uuid AS id,
               $tag$test 🍋$tag$ AS note, :p::text AS first_value, $17::text AS other_value,
               (ARRAY[11,22,33])[1:2] AS part)
        SELECT row_to_json(d)::text, pg_typeof(d.i)::text, pg_typeof(d.b)::text,
               pg_typeof(d.n)::text, pg_typeof(d.amount)::text FROM d";
    let template = template(original);
    for (name, sql) in [
        ("ds_history_original", original),
        ("ds_history_projected", &template),
    ] {
        let planned = plan(sql, 0, 0, Scope::All).unwrap();
        client
            .batch_execute(&format!("PREPARE {name} AS {}", planned[0].sql()))
            .await
            .unwrap();
    }
    let original = client
        .query_one("EXECUTE ds_history_original('first','last')", &[])
        .await
        .unwrap();
    let projected = client.query_one("EXECUTE ds_history_projected('-2147483648','-9223372036854775808','9223372036854775808','19.752','2025-07-17','true',NULL,'test 🍋','first','last','11','22','33','1','2')", &[]).await.unwrap();
    for column in 0..5 {
        assert!(original.get::<_, String>(column) == projected.get::<_, String>(column));
    }
    client.batch_execute("BEGIN; CREATE TEMP TABLE ds_history_edit(id uuid PRIMARY KEY, label text); INSERT INTO ds_history_edit VALUES ('935281fd-bec7-437f-8592-45a326d80fb2', 'before')").await.unwrap();
    let sql = "UPDATE pg_temp.ds_history_edit SET label = 'after' WHERE id = '935281fd-bec7-437f-8592-45a326d80fb2' RETURNING label";
    let (_, draft) = project(sql);
    let planned = plan(&draft.unwrap(), 0, 0, Scope::All).unwrap();
    let prepared = client.prepare(planned[0].sql()).await.unwrap();
    assert_eq!(
        prepared
            .params()
            .iter()
            .map(|p| p.name())
            .collect::<Vec<_>>(),
        ["text", "uuid"]
    );
    client
        .batch_execute(&format!(
            "PREPARE ds_history_edit_again AS {}",
            planned[0].sql()
        ))
        .await
        .unwrap();
    let changed = client
        .query_one(
            "EXECUTE ds_history_edit_again('after','935281fd-bec7-437f-8592-45a326d80fb2')",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(changed.get::<_, String>(0), "after");
    client.batch_execute("ROLLBACK").await.unwrap();
    drop(client);
    worker.await.unwrap().unwrap();
}
