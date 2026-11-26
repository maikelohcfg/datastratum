//! Run inside `scripts/fixtures/manage.py exec --target development --role owner -- ...`.
//! All writable objects below are session-temporary.
use std::env;

use datastratum_sql_text::{Scope, plan, validate_dialect, validate_format};
use tokio::task::JoinHandle;
use tokio_postgres::{Client, Config, Error, NoTls, error::ErrorPosition};

async fn fixture() -> (Client, JoinHandle<Result<(), Error>>) {
    assert_eq!(env::var("PGHOST").as_deref(), Ok("127.0.0.1"));
    assert_eq!(env::var("PGDATABASE").as_deref(), Ok("datastratum_fixture"));
    assert_eq!(env::var("PGUSER").as_deref(), Ok("ds_fixture"));
    let mut config = Config::new();
    config
        .host("127.0.0.1")
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname("datastratum_fixture")
        .user("ds_fixture")
        .password(env::var("PGPASSWORD").unwrap());
    let (client, connection) = config.connect(NoTls).await.unwrap();
    let task = tokio::spawn(connection);
    let status=client.query_one("SELECT target, current_setting('server_version_num')::int, current_setting('standard_conforming_strings')::bool, current_setting('client_encoding') FROM ds_fixture_control.identity",&[]).await.unwrap();
    assert_eq!(status.get::<_, String>(0), "development");
    validate_dialect(
        status.get::<_, i32>(1) as u32 / 10_000,
        status.get(2),
        status.get(3),
    )
    .unwrap();
    (client, task)
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL development fixture"]
async fn planned_and_formatted_source_runs_on_postgres_16() {
    let (client, task) = fixture().await;
    let empty_delimiters = plan(";; SELECT 1; ; -- gap\nSELECT 2;;", 0, 0, Scope::All).unwrap();
    assert_eq!(empty_delimiters.len(), 2);
    for (index, statement) in empty_delimiters.iter().enumerate() {
        let value: i32 = client.query_one(statement.sql(), &[]).await.unwrap().get(0);
        assert_eq!(value, index as i32 + 1);
    }
    client
        .execute(
            "CREATE TEMP TABLE ds_editor_select_test(id int PRIMARY KEY, val text)",
            &[],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO pg_temp.ds_editor_select_test VALUES (1,'unchanged'),(2,'unchanged')",
            &[],
        )
        .await
        .unwrap();

    let sql = "SELECT FROM WHERE;\r\n/* 💾 */ SELECT 'value;  x'; -- change one\r\nUPDATE pg_temp.ds_editor_select_test SET val = 'changed' WHERE id=2; SELECT (";
    let at = |byte| sql[..byte].encode_utf16().count() as u32;
    let queries = plan(
        sql,
        at(sql.find("/*").unwrap()),
        at(sql.find("; SELECT (").unwrap() + 1),
        Scope::Selection,
    )
    .unwrap();
    assert_eq!(queries.len(), 2);
    assert!(
        plan(
            sql,
            at(sql.find("/*").unwrap()),
            at(sql.find(" WHERE id").unwrap()),
            Scope::Selection
        )
        .is_err()
    );
    assert_eq!(
        client
            .query_one(queries[0].sql(), &[])
            .await
            .unwrap()
            .get::<_, String>(0),
        "value;  x"
    );
    assert_eq!(client.execute(queries[1].sql(), &[]).await.unwrap(), 1);
    let long = "with c as (select id, val as \"Case\" from pg_temp.ds_editor_select_test /* preserve */) select \"Case\" from c order by id";
    let formatted = "WITH c AS (\n  SELECT id, val AS \"Case\"\n  FROM pg_temp.ds_editor_select_test /* preserve */\n)\nSELECT \"Case\"\nFROM c\nORDER BY id";
    validate_format(long, 0, 0, formatted).unwrap();
    for text in [long, formatted] {
        let q = &plan(text, 0, 0, Scope::All).unwrap()[0];
        let values: Vec<String> = client
            .query(q.sql(), &[])
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(values, ["unchanged", "changed"]);
    }
    let function = "CREATE FUNCTION pg_temp.ds_editor_atomic() RETURNS int LANGUAGE SQL BEGIN ATOMIC SELECT 1; SELECT CASE WHEN TRUE THEN 2 ELSE 0 END; END; SELECT pg_temp.ds_editor_atomic();";
    let body = plan(function, 0, 0, Scope::All).unwrap();
    client.execute(body[0].sql(), &[]).await.unwrap();
    assert_eq!(
        client
            .query_one(body[1].sql(), &[])
            .await
            .unwrap()
            .get::<_, i32>(0),
        2
    );

    let bad = "SELECT 0;\r\n/* 🎵 */ SELECT '💾', ds_unknown_editor_column";
    let statements = plan(bad, 0, 0, Scope::All).unwrap();
    let error = client.prepare(statements[1].sql()).await.unwrap_err();
    let Some(ErrorPosition::Original(position)) = error.as_db_error().and_then(|e| e.position())
    else {
        panic!("expected an original server character position")
    };
    assert_eq!(
        statements[1].error_offset(*position),
        Some(
            bad[..bad.find("ds_unknown").unwrap()]
                .encode_utf16()
                .count() as u32
        )
    );
    // Functions may change a lexer setting at runtime. A later plan can only
    // be dispatched after rechecking the server's session state.
    client.execute("BEGIN", &[]).await.unwrap();
    let setting = plan(
        "SELECT pg_catalog.set_config('standard_conforming_strings', 'off', true)",
        0,
        0,
        Scope::All,
    )
    .unwrap();
    client.query_one(setting[0].sql(), &[]).await.unwrap();
    let strings: bool = client
        .query_one(
            "SELECT current_setting('standard_conforming_strings')::bool",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(validate_dialect(16, strings, "UTF8").is_err());
    client.execute("ROLLBACK", &[]).await.unwrap();
    let strings: bool = client
        .query_one(
            "SELECT current_setting('standard_conforming_strings')::bool",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(validate_dialect(16, strings, "UTF8").is_ok());
    drop(client);
    task.await.unwrap().unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL development fixture"]
async fn prepared_slots_native_slice_and_utility_parameters_round_trip() {
    let (client, task) = fixture().await;
    let text = "WITH t(stop, field) AS (VALUES (2, 'catalog'::text))
        SELECT (ARRAY[10, 20, 30])[:stop], json_object('k':field)->>'k',
               :amount::int + $9::int + :amount::int, :note::text FROM t";
    let plan_all = |source: &str| plan(source, 0, 0, Scope::All).unwrap();
    let query = &plan_all(text)[0];
    assert_eq!(query.parameters(), [":amount", "$9", ":note"]);
    let literal = "'; /* :hidden */ $9\nexact content";
    let result = client
        .query_one(query.sql(), &[&7i32, &2i32, &literal])
        .await
        .unwrap();
    assert_eq!(result.get::<_, Vec<i32>>(0), [10, 20]);
    assert_eq!(result.get::<_, String>(1), "catalog");
    assert_eq!(result.get::<_, i32>(2), 16);
    assert_eq!(result.get::<_, String>(3), literal);

    let native = "PREPARE ds_planner_native(int) AS SELECT $1 + 1; EXECUTE ds_planner_native(7)";
    let commands = plan_all(native);
    assert!(
        commands
            .iter()
            .all(|q| q.parameters().is_empty() && q.sql() == q.source_sql())
    );
    client.execute(commands[0].sql(), &[]).await.unwrap();
    assert_eq!(
        client
            .query_one(commands[1].sql(), &[])
            .await
            .unwrap()
            .get::<_, i32>(0),
        8
    );

    let source = "SELECT 1;\r\n/* 💾 */ SELECT :long_key::int, $42::text, missing_fixture_column";
    let commands = plan_all(source);
    let error = client.prepare(commands[1].sql()).await.unwrap_err();
    let Some(ErrorPosition::Original(position)) = error.as_db_error().and_then(|e| e.position())
    else {
        panic!("expected PostgreSQL's character position in the prepared SQL");
    };
    assert_eq!(
        commands[1].error_offset(*position),
        Some(
            source[..source.find("missing_fixture_column").unwrap()]
                .encode_utf16()
                .count() as u32
        )
    );
    drop(client);
    task.await.unwrap().unwrap();
}
