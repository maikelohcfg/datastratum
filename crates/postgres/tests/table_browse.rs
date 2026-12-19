//! Project-owned PostgreSQL 16 fixture. All test-created relations are temporary.
#![cfg(feature = "fixtures")]

use std::{env, future::ready, time::Duration};

use datastratum_core::{FilterOperator, Row, TableFilter, TableQuery, TableSort, Value};
use datastratum_postgres::table::{Table, TableError};
use datastratum_postgres::{Config, Event, PageLimits, Session, TransactionStatus};

async fn session() -> Session {
    let mut config = Config::new();
    config
        .host(env::var("PGHOST").expect("fixture PGHOST"))
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname(env::var("PGDATABASE").unwrap())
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

async fn schema(s: &mut Session) -> String {
    match &sql(
        s,
        "SELECT pg_catalog.pg_my_temp_schema()::pg_catalog.regnamespace::pg_catalog.text",
    )
    .await[0][0]
    {
        Value::Text(name) => name.clone(),
        _ => panic!("system namespace type"),
    }
}

fn query(limit: u16) -> TableQuery {
    TableQuery {
        limit,
        ..TableQuery::default()
    }
}
fn integer(value: i64) -> Value {
    Value::Int64(value.to_string())
}
fn criterion(column: i16, operator: FilterOperator, value: Option<Value>) -> TableFilter {
    TableFilter {
        column,
        operator,
        value,
    }
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn composite_keys_quoted_names_null_sort_pagination_typed_values_and_fk() {
    let mut s = session().await;
    sql(&mut s,r#"CREATE TEMP TABLE "Parent "" key" ("part A" int, "part B" bigint, PRIMARY KEY ("part B","part A"))"#).await;
    sql(
        &mut s,
        r#"INSERT INTO "Parent "" key" VALUES (1,9007199254740993),(2,9007199254740993)"#,
    )
    .await;
    sql(&mut s,r#"CREATE TEMP TABLE "Data "";--" ("primary A" int NOT NULL, "primary B" int NOT NULL, "sort key" text, amount numeric(28,12), bytes bytea, pa int, pb bigint, "generated id" int GENERATED ALWAYS AS IDENTITY, computed int GENERATED ALWAYS AS ("primary A"+1) STORED, with_default int DEFAULT 9, PRIMARY KEY ("primary B","primary A"), CONSTRAINT "browse parent" FOREIGN KEY (pb,pa) REFERENCES "Parent "" key" ("part B","part A"))"#).await;
    sql(&mut s,r#"INSERT INTO "Data "";--" ("primary A","primary B","sort key",amount,bytes,pa,pb) VALUES (2,1,NULL,1.000000000001,'\x00ff',2,9007199254740993),(1,1,'same',1000000000000000.123456789012,'\x00ff',1,9007199254740993),(1,2,'same',0,'\x',NULL,NULL),(2,2,NULL,2,NULL,NULL,NULL),(3,2,'last',3,'\xdead',NULL,NULL)"#).await;
    let ns = schema(&mut s).await;
    let table = Table::describe(&mut s, &ns, "Data \";--").await.unwrap();
    assert_eq!(table.kind, "table");
    assert!(table.mutable_relation() && table.privileges.update);
    assert_eq!(table.key.as_ref().unwrap().columns, vec![2, 1]);
    assert!(table.column(8).unwrap().identity_always);
    assert!(table.column(9).unwrap().generated);
    assert!(table.column(10).unwrap().has_default);
    assert_eq!(table.column(4).unwrap().native_type, "numeric(28,12)");
    let q = TableQuery {
        order: vec![TableSort {
            column: 3,
            descending: true,
            nulls_first: true,
        }],
        ..query(2)
    };
    let first = table.page(&mut s, &q, None).await.unwrap();
    assert_eq!(
        first
            .rows
            .iter()
            .map(|r| r.identity.as_ref().unwrap().key.clone())
            .collect::<Vec<_>>(),
        [["1", "2"], ["2", "2"]]
    );
    assert!(first.rows.iter().all(|r| r.values[2] == Value::Null));
    let cursor = first.next.unwrap();
    let repeated = table.page(&mut s, &q, None).await.unwrap().next.unwrap();
    assert!(repeated == cursor);
    let second = table.page(&mut s, &q, Some(&cursor)).await.unwrap();
    assert_eq!(
        second
            .rows
            .iter()
            .map(|r| r.identity.as_ref().unwrap().key.clone())
            .collect::<Vec<_>>(),
        [["1", "1"], ["2", "1"]]
    );
    assert_eq!(
        second.rows[0].values[3],
        Value::Decimal("1000000000000000.123456789012".into())
    );
    assert_eq!(second.rows[0].values[4], Value::Bytes(vec![0, 255]));
    assert_eq!(second.rows[1].values[4], Value::Bytes(vec![]));
    let last = table.page(&mut s, &q, second.next.as_ref()).await.unwrap();
    assert_eq!(last.rows.len(), 1);
    assert!(!last.has_more);
    let fk = &table.foreign_keys[0];
    assert_eq!(
        fk.columns
            .iter()
            .map(|c| (c.source, c.target))
            .collect::<Vec<_>>(),
        [(7, 2), (6, 1)]
    );
    let destination = Table::describe(&mut s, &ns, "Parent \" key").await.unwrap();
    let target = table
        .foreign_target(&second.rows[0], fk.oid)
        .unwrap()
        .unwrap();
    let jump = destination
        .page(&mut s, &target.query(&destination, 2).unwrap(), None)
        .await
        .unwrap();
    assert_eq!(jump.rows[0].values, [integer(1), integer(9007199254740993)]);
    assert!(
        table
            .foreign_target(&second.rows[1], fk.oid)
            .unwrap()
            .is_none()
    );
    let mut other_order = q.clone();
    other_order.order[0].nulls_first = false;
    assert!(matches!(
        table.page(&mut s, &other_order, Some(&cursor)).await,
        Err(TableError::StaleHandle)
    ));
    let end_nulls = table.page(&mut s, &other_order, None).await.unwrap();
    assert_eq!(end_nulls.rows[0].values[2], Value::Text("same".into()));
    assert!(matches!(
        table.page(&mut session().await, &q, None).await,
        Err(TableError::WrongSession)
    ));
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);
    table.verify_current(&mut s).await.unwrap();
    sql(
        &mut s,
        r#"ALTER TABLE "Data "";--" DROP CONSTRAINT "browse parent""#,
    )
    .await;
    assert!(matches!(
        table.verify_current(&mut s).await,
        Err(TableError::Changed)
    ));
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn unique_key_eligibility_and_honest_read_only_duplicates() {
    let mut s = session().await;
    sql(
        &mut s,
        "CREATE TEMP TABLE alternate(code text NOT NULL, label text, extra text)",
    )
    .await;
    sql(
        &mut s,
        "CREATE UNIQUE INDEX good_alternate ON alternate (code) INCLUDE (extra)",
    )
    .await;
    sql(&mut s,"INSERT INTO alternate VALUES ('a','duplicate',NULL),('b','duplicate',NULL),('c','duplicate','x')").await;
    let ns = schema(&mut s).await;
    let keyed = Table::describe(&mut s, &ns, "alternate").await.unwrap();
    assert!(!keyed.key.as_ref().unwrap().primary);
    assert_eq!(keyed.key.as_ref().unwrap().columns, [1]);
    let mut cursor = None;
    for code in ["a", "b", "c"] {
        let page = keyed
            .page(&mut s, &query(1), cursor.as_ref())
            .await
            .unwrap();
        assert_eq!(page.rows[0].values[0], Value::Text(code.into()));
        cursor = page.next;
    }
    assert!(cursor.is_none());
    sql(
        &mut s,
        "CREATE TEMP TABLE ambiguous(code text, extra text NOT NULL)",
    )
    .await;
    for index in [
        "CREATE UNIQUE INDEX null_key ON ambiguous(code)",
        "CREATE UNIQUE INDEX partial_key ON ambiguous(extra) WHERE code IS NOT NULL",
        "CREATE UNIQUE INDEX expression_key ON ambiguous(lower(extra)) WHERE code IS NOT NULL",
        "CREATE UNIQUE INDEX alternate_opclass ON ambiguous(extra text_pattern_ops) WHERE code IS NOT NULL",
    ] {
        sql(&mut s, index).await;
    }
    sql(
        &mut s,
        "INSERT INTO ambiguous VALUES (NULL,'dup'),(NULL,'dup'),(NULL,'dup'),('skip','x'),('last','dup-z')",
    )
    .await;
    sql(
        &mut s,
        "CREATE TEMP VIEW duplicate_view AS SELECT extra FROM ambiguous",
    )
    .await;
    for name in ["ambiguous", "duplicate_view"] {
        let t = Table::describe(&mut s, &ns, name).await.unwrap();
        assert!(!t.mutable_relation() && t.key.is_none());
        let extra = if name == "ambiguous" { 2 } else { 1 };
        let q = TableQuery {
            filters: vec![criterion(
                extra,
                FilterOperator::Contains,
                Some(Value::Text("dup".into())),
            )],
            order: vec![TableSort {
                column: extra,
                descending: true,
                nulls_first: false,
            }],
            ..query(2)
        };
        let first = t.page(&mut s, &q, None).await.unwrap();
        assert!(first.has_more && first.next.is_some());
        assert_eq!(first.rows.len(), 2);
        assert_eq!(
            first.rows[0].values[extra as usize - 1],
            Value::Text("dup-z".into())
        );
        let second = t.page(&mut s, &q, first.next.as_ref()).await.unwrap();
        assert!(!second.has_more && second.next.is_none());
        assert_eq!(second.rows.len(), 2);
        assert_eq!(first.rows[1].values, second.rows[0].values);
        assert_eq!(second.rows[0].values, second.rows[1].values);
        assert!(
            first
                .rows
                .iter()
                .chain(&second.rows)
                .all(|r| r.identity.is_none())
        );
        assert!(matches!(
            t.page(&mut s, &query(2), first.next.as_ref()).await,
            Err(TableError::StaleHandle)
        ));
    }
    for definition in [
        "CREATE TEMP TABLE deferred(i int UNIQUE DEFERRABLE INITIALLY IMMEDIATE NOT NULL)",
        "CREATE TEMP TABLE class_only(i text NOT NULL)",
        "CREATE UNIQUE INDEX pattern_only ON class_only(i text_pattern_ops)",
        "CREATE TEMP TABLE parent(i int PRIMARY KEY)",
        "CREATE TEMP TABLE child() INHERITS(parent)",
    ] {
        sql(&mut s, definition).await;
    }
    for name in ["deferred", "class_only", "parent", "child"] {
        assert!(
            Table::describe(&mut s, &ns, name)
                .await
                .unwrap()
                .key
                .is_none()
        );
    }
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn filters_limits_conflict_lookup_ddl_drift_and_column_privileges() {
    let mut s = session().await;
    sql(&mut s,"CREATE TEMP TABLE lookup(id bigint PRIMARY KEY, label text, secret text, payload json, version int DEFAULT 0)").await;
    sql(&mut s,"INSERT INTO lookup(id,label,secret,payload) VALUES (1,'same','secret','{}'),(2,'same','secret',NULL),(3,NULL,'secret','[]')").await;
    let ns = schema(&mut s).await;
    let t = Table::describe(&mut s, &ns, "lookup").await.unwrap();
    let criteria = |filters| TableQuery {
        filters,
        ..query(5)
    };
    let mut filtered = t
        .page(
            &mut s,
            &criteria(vec![
                criterion(1, FilterOperator::Ge, Some(integer(1))),
                criterion(1, FilterOperator::Lt, Some(integer(3))),
                criterion(2, FilterOperator::Eq, Some(Value::Text("same".into()))),
                criterion(4, FilterOperator::IsNotNull, None),
            ]),
            None,
        )
        .await
        .unwrap();
    assert_eq!(filtered.rows.len(), 1);
    assert_eq!(filtered.rows[0].values[0], integer(1));
    let original = filtered.rows.pop().unwrap().identity.unwrap();
    sql(&mut s, "UPDATE lookup SET version=version+1 WHERE id=1").await;
    let refreshed = t.current_row(&mut s, &original).await.unwrap().unwrap();
    assert_ne!(refreshed.identity.as_ref().unwrap().xmin, original.xmin);
    assert_eq!(refreshed.values[4], integer(1));
    sql(&mut s, "DELETE FROM lookup WHERE id=1").await;
    assert!(t.current_row(&mut s, &original).await.unwrap().is_none());
    let injection = criteria(vec![criterion(
        2,
        FilterOperator::Eq,
        Some(Value::Text("x' OR true --".into())),
    )]);
    assert!(
        t.page(&mut s, &injection, None)
            .await
            .unwrap()
            .rows
            .is_empty()
    );
    for invalid in [
        criteria(vec![criterion(32767, FilterOperator::IsNull, None)]),
        criteria(vec![criterion(
            4,
            FilterOperator::Eq,
            Some(Value::Json("{}".into())),
        )]),
        criteria(vec![criterion(
            1,
            FilterOperator::IsNull,
            Some(Value::Null),
        )]),
        criteria(vec![criterion(
            1,
            FilterOperator::Eq,
            Some(Value::Bool(true)),
        )]),
        query(0),
        query(1001),
    ] {
        assert!(t.page(&mut s, &invalid, None).await.is_err());
    }
    let error = t
        .page(
            &mut s,
            &criteria(vec![criterion(
                1,
                FilterOperator::Eq,
                Some(Value::Text("not an integer".into())),
            )]),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.sqlstate(), Some("22P02"));
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);
    sql(
        &mut s,
        "ALTER TABLE lookup RENAME COLUMN label TO label_new",
    )
    .await;
    assert!(matches!(
        t.page(&mut s, &query(1), None).await,
        Err(TableError::Changed)
    ));
    sql(&mut s, "GRANT SELECT(id,label_new) ON lookup TO ds_reader").await;
    sql(
        &mut s,
        "CREATE TEMP VIEW restricted_empty AS SELECT id,label_new,secret FROM lookup WHERE FALSE",
    )
    .await;
    sql(&mut s, "GRANT SELECT(id) ON restricted_empty TO ds_reader").await;
    sql(
        &mut s,
        "CREATE TEMP TABLE restricted_blank (id bigint PRIMARY KEY, secret text)",
    )
    .await;
    sql(&mut s, "GRANT SELECT(id) ON restricted_blank TO ds_reader").await;
    sql(&mut s, "SET ROLE ds_reader").await;
    let restricted = Table::describe(&mut s, &ns, "lookup").await.unwrap();
    assert!(
        !restricted.privileges.select
            && !restricted.privileges.update
            && !restricted.mutable_relation()
    );
    let visible = restricted
        .visible_columns()
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(visible, ["id", "label_new"]);
    let page = restricted.page(&mut s, &query(1), None).await.unwrap();
    assert!(page.next.is_some() && page.rows[0].identity.is_none());
    assert_eq!(page.rows[0].values.len(), 2);
    assert!(
        restricted
            .page(
                &mut s,
                &criteria(vec![criterion(3, FilterOperator::IsNull, None)]),
                None
            )
            .await
            .is_err()
    );
    let seed = Table::describe(&mut s, "public", "customers")
        .await
        .unwrap();
    for name in ["restricted_blank", "restricted_empty"] {
        let empty = Table::describe(&mut s, &ns, name).await.unwrap();
        assert!(!empty.privileges.select);
        assert_eq!(empty.visible_columns().count(), 1);
        let page = empty.page(&mut s, &query(3), None).await.unwrap();
        assert!(page.rows.is_empty() && !page.has_more && page.next.is_none());
    }
    assert!(seed.privileges.select && !seed.privileges.update && !seed.privileges.delete);
    assert_eq!(
        seed.page(&mut s, &query(1), None).await.unwrap().rows.len(),
        1
    );
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn byte_bounded_continuation_and_dropped_read_retires_its_session() {
    let mut s = session().await;
    sql(
        &mut s,
        "CREATE TEMP TABLE wide(i int PRIMARY KEY, data text NOT NULL)",
    )
    .await;
    sql(
        &mut s,
        "INSERT INTO wide SELECT i,repeat('x',80000) FROM generate_series(1,36) i",
    )
    .await;
    let ns = schema(&mut s).await;
    let table = Table::describe(&mut s, &ns, "wide").await.unwrap();
    let q = query(100);
    let filtered = TableQuery {
        filters: vec![criterion(1, FilterOperator::Gt, Some(integer(6)))],
        ..q.clone()
    };
    assert_eq!(
        table
            .count(&mut s, &filtered, tokio::sync::watch::channel(false).1)
            .await
            .unwrap(),
        30
    );
    // A seek needs a stop that someone can set.
    assert!(matches!(
        table
            .page_window(&mut s, &filtered, None, Some(25), 3, None)
            .await,
        Err(TableError::Unsupported)
    ));
    // Nor does a stop whose sender is gone.
    let (gone, unstoppable) = tokio::sync::watch::channel(false);
    drop(gone);
    assert!(matches!(
        table
            .page_window(&mut s, &filtered, None, Some(25), 3, Some(unstoppable))
            .await,
        Err(TableError::Unsupported)
    ));
    let (_stop, receiver) = tokio::sync::watch::channel(false);
    let seek = table
        .page_window(&mut s, &filtered, None, Some(25), 3, Some(receiver))
        .await
        .unwrap();
    assert_eq!(
        seek.rows
            .iter()
            .map(|row| row.values[0].clone())
            .collect::<Vec<_>>(),
        [integer(32), integer(33), integer(34)]
    );
    let continuation = table
        .page_window(&mut s, &filtered, seek.next.as_ref(), None, 2, None)
        .await
        .unwrap();
    assert_eq!(
        continuation
            .rows
            .iter()
            .map(|row| row.values[0].clone())
            .collect::<Vec<_>>(),
        [integer(35), integer(36)]
    );
    assert!(!continuation.has_more);
    let mut cursor = None;
    let mut next_id = 1;
    loop {
        let page = table.page(&mut s, &q, cursor.as_ref()).await.unwrap();
        assert!(!page.rows.is_empty() && page.rows.len() < 15);
        for r in page.rows {
            assert_eq!(r.values[0], integer(next_id));
            next_id += 1;
        }
        cursor = page.next;
        if cursor.is_none() {
            assert!(!page.has_more);
            break;
        }
    }
    assert_eq!(next_id, 37);
    sql(
        &mut s,
        "CREATE TEMP VIEW slow_table_browse AS SELECT 1 AS visible FROM pg_sleep(10)",
    )
    .await;
    let slow = Table::describe(&mut s, &ns, "slow_table_browse")
        .await
        .unwrap();
    let (cancel, receive) = tokio::sync::watch::channel(false);
    let q = query(1);
    let (count, ()) = tokio::join!(slow.count(&mut s, &q, receive), async {
        tokio::time::sleep(Duration::from_millis(250)).await;
        cancel.send(true).unwrap();
    });
    assert!(
        matches!(count, Err(TableError::Native(err)) if err.operation_state() == datastratum_core::OperationState::Cancelled)
    );
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);
    assert!(
        tokio::time::timeout(
            Duration::from_millis(100),
            slow.page(&mut s, &query(1), None)
        )
        .await
        .is_err()
    );
    assert_eq!(s.transaction_status(), TransactionStatus::Unknown);
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn fresh_session_verification_rechecks_database_role_and_exact_key() {
    let mut s = session().await;
    let t = Table::describe(&mut s, "public", "customers")
        .await
        .unwrap();
    let first = t.page(&mut s, &query(1), None).await.unwrap();
    let id = first.rows[0].identity.as_ref().unwrap();
    let original = t.verification_key(id).unwrap();
    let explicit = t
        .insert_verification_key(&[(1, Some(id.key[0].clone()))])
        .unwrap()
        .unwrap();
    assert!(t.insert_verification_key(&[]).unwrap().is_none());
    assert!(t.insert_verification_key(&[(1, None)]).unwrap().is_none());
    let mut fresh = session().await;
    let other = Table::describe(&mut fresh, "public", "customers")
        .await
        .unwrap();
    t.verify_fresh_relation(&other, &mut fresh).await.unwrap();
    assert!(matches!(
        t.verify_fresh_relation(&t, &mut s).await,
        Err(TableError::WrongSession)
    ));
    for native in [original, explicit] {
        assert_eq!(
            native
                .current(&other, &mut fresh)
                .await
                .unwrap()
                .unwrap()
                .values,
            first.rows[0].values
        );
    }
    let impossible = t
        .insert_verification_key(&[(1, Some("-9223372036854775808".into()))])
        .unwrap()
        .unwrap();
    assert!(
        impossible
            .current(&other, &mut fresh)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        impossible.current(&other, &mut s).await,
        Err(TableError::WrongSession)
    ));
    sql(&mut fresh, "SET ROLE ds_reader").await;
    let mismatched = Table::describe(&mut fresh, "public", "customers")
        .await
        .unwrap();
    assert!(matches!(
        impossible.current(&mismatched, &mut fresh).await,
        Err(TableError::Changed)
    ));
    s.close().await.unwrap();
    fresh.close().await.unwrap();
}

#[tokio::test]
#[ignore = "creates a session-owned million-row temporary table on the PostgreSQL fixture"]
async fn keyed_browse_filters_and_pages_the_tail_of_a_million_real_rows() {
    let mut s = session().await;
    sql(
        &mut s,
        "CREATE TEMP TABLE million(id bigint NOT NULL PRIMARY KEY, group_id integer NOT NULL)",
    )
    .await;
    sql(
        &mut s,
        "INSERT INTO million SELECT i,i%5 FROM generate_series(1,1000000) AS i",
    )
    .await;
    sql(&mut s, "ANALYZE million").await;
    let ns = schema(&mut s).await;
    let started = std::time::Instant::now();
    let t = Table::describe(&mut s, &ns, "million").await.unwrap();
    let q = TableQuery {
        filters: vec![criterion(1, FilterOperator::Ge, Some(integer(999950)))],
        ..query(32)
    };
    let one = t.page(&mut s, &q, None).await.unwrap();
    assert_eq!(one.rows.len(), 32);
    assert_eq!(one.rows[0].values[0], integer(999950));
    let two = t.page(&mut s, &q, one.next.as_ref()).await.unwrap();
    assert_eq!(two.rows.len(), 19);
    assert!(!two.has_more);
    assert_eq!(two.rows[0].values[0], integer(999982));
    assert_eq!(two.rows[18].values[0], integer(1000000));
    eprintln!(
        "million-row catalog + two tail pages: {} ms",
        started.elapsed().as_millis()
    );
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn read_only_connection_preserves_role_search_path_and_reports_oversized_values() {
    let mut s = session().await;
    sql(
        &mut s,
        "CREATE TEMP TABLE settings_probe(id int PRIMARY KEY)",
    )
    .await;
    sql(&mut s, "INSERT INTO settings_probe VALUES (1)").await;
    sql(
        &mut s,
        "CREATE TEMP VIEW inspect_path AS SELECT current_setting('search_path') AS visible_path",
    )
    .await;
    sql(
        &mut s,
        "CREATE TEMP VIEW oversized_probe AS SELECT repeat('x',1100000) AS large_value",
    )
    .await;
    let ns = schema(&mut s).await;
    sql(&mut s, "SET search_path TO public,pg_catalog").await;
    sql(&mut s, "SET default_transaction_read_only TO on").await;
    let readonly = Table::describe(&mut s, &ns, "settings_probe")
        .await
        .unwrap();
    assert!(
        readonly.privileges.update && readonly.read_only_connection && !readonly.mutable_relation()
    );
    let page = readonly.page(&mut s, &query(1), None).await.unwrap();
    assert_eq!(page.rows[0].values[0], integer(1));
    assert!(page.rows[0].identity.is_none());
    let expected = sql(&mut s, "SELECT pg_catalog.current_setting('search_path')").await;
    let path = Table::describe(&mut s, &ns, "inspect_path").await.unwrap();
    assert_eq!(
        path.page(&mut s, &query(1), None).await.unwrap().rows[0].values,
        expected[0]
    );
    let wide = Table::describe(&mut s, &ns, "oversized_probe")
        .await
        .unwrap();
    assert!(matches!(
        wide.page(&mut s, &query(1), None).await,
        Err(TableError::Native(datastratum_postgres::Error::RowTooLarge))
    ));
    assert_eq!(s.transaction_status(), TransactionStatus::Unknown);
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn grid_literal_contains_and_enum_edits() {
    use datastratum_postgres::table::changes::{ApplyOutcome, Change, FieldEdit, apply, prepare};
    let mut s = session().await;
    sql(&mut s, "CREATE TEMP TABLE grid_anchor (id int)").await;
    sql(
        &mut s,
        "CREATE TYPE pg_temp.grid_priority AS ENUM ('low', 'high', 'done')",
    )
    .await;
    sql(&mut s, "CREATE TEMP TABLE grid_enum (id int PRIMARY KEY, note text, priority pg_temp.grid_priority)").await;
    sql(
        &mut s,
        "INSERT INTO grid_enum VALUES (1, 'title %_', 'high'), (2, 'title abc', 'low')",
    )
    .await;
    let ns = schema(&mut s).await;
    let table = Table::describe(&mut s, &ns, "grid_enum").await.unwrap();
    assert_eq!(
        table.column(3).unwrap().enum_options,
        ["low", "high", "done"]
    );
    let filter = TableQuery {
        filters: vec![criterion(
            2,
            FilterOperator::Contains,
            Some(Value::Text("%_".into())),
        )],
        ..query(2)
    };
    let contains = table.page(&mut s, &filter, None).await.unwrap();
    assert_eq!(contains.rows.len(), 1);
    assert_eq!(contains.rows[0].values[0], integer(1));
    let prepared = prepare(
        &s,
        &table,
        vec![Change::Update {
            original: contains.rows[0].identity.clone().unwrap(),
            fields: vec![FieldEdit {
                column: "priority".into(),
                value: Some("done".into()),
            }],
        }],
    )
    .unwrap();
    assert!(matches!(apply(&mut s, prepared, |_| ready(true)).await,
        ApplyOutcome::Committed { affected } if affected == vec![1]));
    assert_eq!(
        sql(&mut s, "SELECT priority::text FROM grid_enum WHERE id=1").await[0],
        [Value::Text("done".into())]
    );
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn table_data_reads_300_columns_and_pages_up_to_1000_rows() {
    use datastratum_postgres::table::changes::{ApplyOutcome, Change, FieldEdit, apply, prepare};

    let mut s = session().await;
    let columns = (1..=299)
        .map(|i| format!("c{i} integer"))
        .collect::<Vec<_>>()
        .join(", ");
    sql(
        &mut s,
        &format!("CREATE TEMP TABLE wide_grid ({columns}, id integer PRIMARY KEY)"),
    )
    .await;
    sql(
        &mut s,
        "INSERT INTO wide_grid (c299,id) SELECT i,i FROM generate_series(1,450) AS g(i)",
    )
    .await;
    sql(
        &mut s,
        "CREATE TEMP TABLE compact_grid (id integer PRIMARY KEY)",
    )
    .await;
    sql(
        &mut s,
        "INSERT INTO compact_grid SELECT i FROM generate_series(1,1105) AS g(i)",
    )
    .await;
    let ns = schema(&mut s).await;
    let table = Table::describe(&mut s, &ns, "wide_grid").await.unwrap();
    let large = query(1000);
    let first = table.page(&mut s, &large, None).await.unwrap();
    assert_eq!(table.visible_columns().count(), 300);
    assert_eq!(first.rows[0].values[299], integer(1));
    assert!(first.rows.len() < 450 && first.has_more);
    let next = table
        .page(&mut s, &large, first.next.as_ref())
        .await
        .unwrap();
    assert_eq!(
        next.rows[0].values[299],
        integer(first.rows.len() as i64 + 1)
    );
    let reviewed = prepare(
        &s,
        &table,
        vec![Change::Update {
            original: first.rows[0].identity.clone().unwrap(),
            fields: vec![FieldEdit {
                column: "c299".into(),
                value: Some("999".into()),
            }],
        }],
    )
    .unwrap();
    assert!(matches!(apply(&mut s, reviewed, |_| ready(true)).await,
        ApplyOutcome::Committed { affected } if affected == vec![1]));
    assert_eq!(
        sql(&mut s, "SELECT c299 FROM wide_grid WHERE id=1").await[0][0],
        integer(999)
    );

    let compact = Table::describe(&mut s, &ns, "compact_grid").await.unwrap();
    for limit in [25, 50, 100, 250, 500, 1000] {
        let query = query(limit);
        let first = compact.page(&mut s, &query, None).await.unwrap();
        assert_eq!(first.rows.len(), usize::from(limit));
        let next = compact
            .page(&mut s, &query, first.next.as_ref())
            .await
            .unwrap();
        assert_eq!(next.rows[0].values[0], integer(i64::from(limit) + 1));
    }
    s.close().await.unwrap();
}

/// PostgreSQL 18 marks a column with a NOT VALID NOT NULL constraint as
/// attnotnull although earlier rows can still be NULL. On older servers the
/// same table has no constraint and must behave identically.
#[tokio::test]
#[ignore = "requires a PostgreSQL loopback fixture; run on 16 and on 18"]
async fn unvalidated_not_null_keeps_null_rows_in_sorted_and_keyed_paging() {
    let mut s = session().await;
    let version = match &sql(&mut s, "SHOW server_version_num").await[0][0] {
        Value::Text(text) => text.parse::<u32>().unwrap(),
        _ => panic!("server version type"),
    };
    sql(
        &mut s,
        "CREATE TEMP TABLE unvalidated(id int PRIMARY KEY, v int, code int)",
    )
    .await;
    sql(
        &mut s,
        "CREATE UNIQUE INDEX unvalidated_code ON unvalidated (code)",
    )
    .await;
    sql(&mut s, "INSERT INTO unvalidated VALUES (1,7,10),(2,NULL,NULL),(3,11,30),(4,12,40),(5,NULL,50),(6,10,60)").await;
    if version >= 180000 {
        sql(&mut s, "ALTER TABLE unvalidated ADD CONSTRAINT v_present NOT NULL v NOT VALID, ADD CONSTRAINT code_present NOT NULL code NOT VALID").await;
        let flagged = sql(&mut s, "SELECT count(*) FROM pg_attribute WHERE attrelid='unvalidated'::regclass AND attname IN ('v','code') AND attnotnull").await;
        assert_eq!(flagged[0][0], integer(2));
    }
    let ns = schema(&mut s).await;
    let table = Table::describe(&mut s, &ns, "unvalidated").await.unwrap();
    assert!(table.column(2).unwrap().nullable);
    assert!(table.column(3).unwrap().nullable);
    assert_eq!(table.key.as_ref().unwrap().columns, [1]);
    let sorted = TableQuery {
        order: vec![TableSort {
            column: 2,
            descending: false,
            nulls_first: false,
        }],
        ..query(2)
    };
    let mut cursor = None;
    let mut seen = Vec::new();
    loop {
        let page = table.page(&mut s, &sorted, cursor.as_ref()).await.unwrap();
        seen.extend(page.rows.iter().map(|row| row.values[0].clone()));
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(seen, [1, 6, 3, 4, 2, 5].map(integer));

    // Without the primary key the unique index on `code` is not a reliable key.
    sql(
        &mut s,
        "CREATE TEMP TABLE unvalidated_alternate(code int, label text)",
    )
    .await;
    sql(
        &mut s,
        "CREATE UNIQUE INDEX unvalidated_alternate_code ON unvalidated_alternate (code)",
    )
    .await;
    sql(
        &mut s,
        "INSERT INTO unvalidated_alternate VALUES (1,'a'),(NULL,'b'),(3,'c')",
    )
    .await;
    if version >= 180000 {
        sql(&mut s, "ALTER TABLE unvalidated_alternate ADD CONSTRAINT alternate_present NOT NULL code NOT VALID").await;
    }
    let alternate = Table::describe(&mut s, &ns, "unvalidated_alternate")
        .await
        .unwrap();
    assert!(alternate.key.is_none());
    assert!(alternate.column(1).unwrap().nullable);
}
