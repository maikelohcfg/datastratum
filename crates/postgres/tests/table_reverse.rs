//! Reading Table Data in both directions on the project-owned PostgreSQL fixture.
//! Every relation is temporary.
#![cfg(feature = "fixtures")]

use std::{env, future::ready, time::Duration};

use datastratum_core::{
    FilterOperator, OperationState, Row, TableFilter, TableQuery, TableSort, Value,
};
use datastratum_postgres::table::{PageRequest, Paging, Table, TableError, TablePage};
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

fn texts(rows: Vec<Row>) -> Vec<String> {
    rows.into_iter()
        .map(|row| match &row[0] {
            Value::Text(text) => text.clone(),
            other => panic!("tag {other:?}"),
        })
        .collect()
}

/// The `tag` column of each row on a page.
fn tags(table: &Table, page: &TablePage) -> Vec<String> {
    let index = table
        .visible_columns()
        .position(|column| column.name == "tag")
        .expect("tag column");
    page.rows
        .iter()
        .map(|row| match &row.values[index] {
            Value::Text(text) => text.clone(),
            other => panic!("tag {other:?}"),
        })
        .collect()
}

/// Every read passes a live stop receiver, as the desktop does, so each page — including
/// Previous reaching the start, which reads the first page with a second statement, and
/// the ctid window loop — runs on the cancellable path. A stop is observed, never
/// consumed: each statement takes a fresh cancel handle from its own operation.
async fn read(
    s: &mut Session,
    table: &Table,
    query: &TableQuery,
    request: PageRequest<'_>,
) -> TablePage {
    let (_stop, receiver) = tokio::sync::watch::channel(false);
    table
        .browse(s, query, request, query.limit, Some(receiver))
        .await
        .unwrap()
}

/// Every row by Next from the first page, and every row by Previous from Last.
async fn walk(s: &mut Session, table: &Table, query: &TableQuery) -> (Vec<String>, Vec<String>) {
    let mut forward = Vec::new();
    let mut page = read(s, table, query, PageRequest::First).await;
    assert!(page.at_start && page.previous.is_none());
    loop {
        forward.extend(tags(table, &page));
        let Some(next) = page.next.take() else { break };
        page = read(s, table, query, PageRequest::After(&next)).await;
        assert!(!page.at_start && page.previous.is_some());
    }
    let mut backward: Vec<String> = Vec::new();
    let mut page = read(s, table, query, PageRequest::Last).await;
    assert!(page.next.is_none() && !page.has_more || page.at_start);
    loop {
        let mut rows = tags(table, &page);
        if page.at_start {
            // Reaching the start reads the whole first page; keep the rows not yet seen.
            let cut = backward
                .first()
                .and_then(|first| rows.iter().position(|tag| tag == first))
                .unwrap_or(rows.len());
            rows.truncate(cut);
        }
        rows.extend(backward);
        backward = rows;
        let Some(previous) = page.previous.take() else {
            break;
        };
        assert!(!page.at_start);
        page = read(s, table, query, PageRequest::Before(&previous)).await;
    }
    (forward, backward)
}

fn sorted(order: &[(i16, bool, bool)], limit: u16, filters: Vec<TableFilter>) -> TableQuery {
    TableQuery {
        filters,
        order: order
            .iter()
            .map(|&(column, descending, nulls_first)| TableSort {
                column,
                descending,
                nulls_first,
            })
            .collect(),
        limit,
    }
}

async fn check(s: &mut Session, table: &Table, query: &TableQuery, truth: &str) {
    let expected = texts(sql(s, truth).await);
    let (forward, backward) = walk(s, table, query).await;
    assert_eq!(forward, expected, "forward: {truth}");
    assert_eq!(backward, expected, "backward: {truth}");
}

const ROWS: &str = "SELECT g, CASE WHEN g % 5 = 0 THEN NULL ELSE g % 7 END, \
    CASE WHEN g % 3 = 0 THEN NULL ELSE 'v' || (g % 4) END, 'tag-' || g FROM generate_series(1, 97) g";

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn keyed_tables_read_backwards_in_every_order() {
    let mut s = session().await;
    // pg_my_temp_schema() is set once the session creates its first temporary relation.
    sql(&mut s, "CREATE TEMP TABLE temp_schema_marker ()").await;
    let ns = schema(&mut s).await;
    sql(
        &mut s,
        "CREATE TEMP TABLE numeric_key (id bigint PRIMARY KEY, grp int, label text, tag text)",
    )
    .await;
    sql(&mut s, &format!("INSERT INTO numeric_key {ROWS}")).await;
    sql(
        &mut s,
        "CREATE TEMP TABLE uuid_key (id uuid PRIMARY KEY, grp int, label text, tag text)",
    )
    .await;
    sql(&mut s, &format!("INSERT INTO uuid_key SELECT md5('u' || g)::uuid, grp, label, tag FROM ({ROWS}) r(g, grp, label, tag)")).await;
    // A composite key whose second column sorts descending in one of the orders below.
    sql(&mut s, "CREATE TEMP TABLE composite_key (region text, seq int, grp int, label text, tag text, PRIMARY KEY (region, seq))").await;
    sql(&mut s, &format!("INSERT INTO composite_key SELECT (ARRAY['north','south','east'])[1 + g % 3], g, grp, label, tag FROM ({ROWS}) r(g, grp, label, tag)")).await;
    for name in ["numeric_key", "uuid_key"] {
        let table = Table::describe(&mut s, &ns, name).await.unwrap();
        let (id, grp, label) = (1, 2, 3);
        for limit in [1, 7, 100] {
            check(
                &mut s,
                &table,
                &sorted(&[], limit, vec![]),
                &format!("SELECT tag FROM {name} ORDER BY id"),
            )
            .await;
        }
        check(
            &mut s,
            &table,
            &sorted(&[(grp, true, true)], 6, vec![]),
            &format!("SELECT tag FROM {name} ORDER BY grp DESC NULLS FIRST, id"),
        )
        .await;
        check(
            &mut s,
            &table,
            &sorted(&[(label, false, false), (grp, true, false)], 5, vec![]),
            &format!("SELECT tag FROM {name} ORDER BY label NULLS LAST, grp DESC NULLS LAST, id"),
        )
        .await;
        check(
            &mut s,
            &table,
            &sorted(&[(label, true, true), (id, true, false)], 8, vec![]),
            &format!("SELECT tag FROM {name} ORDER BY label DESC NULLS FIRST, id DESC"),
        )
        .await;
        let filter = TableFilter {
            column: grp,
            operator: FilterOperator::Gt,
            value: Some(Value::Int64("2".into())),
        };
        check(
            &mut s,
            &table,
            &sorted(&[(grp, false, true)], 4, vec![filter]),
            &format!("SELECT tag FROM {name} WHERE grp > 2 ORDER BY grp NULLS FIRST, id"),
        )
        .await;
        let page = read(&mut s, &table, &sorted(&[], 7, vec![]), PageRequest::First).await;
        assert_eq!(page.paging, Paging::Key);
    }
    let table = Table::describe(&mut s, &ns, "composite_key").await.unwrap();
    let (region, seq, grp) = (1, 2, 3);
    check(
        &mut s,
        &table,
        &sorted(&[], 9, vec![]),
        "SELECT tag FROM composite_key ORDER BY region, seq",
    )
    .await;
    check(
        &mut s,
        &table,
        &sorted(&[(seq, true, false)], 9, vec![]),
        "SELECT tag FROM composite_key ORDER BY seq DESC, region",
    )
    .await;
    check(
        &mut s,
        &table,
        &sorted(&[(region, true, false), (grp, false, true)], 4, vec![]),
        "SELECT tag FROM composite_key ORDER BY region DESC, grp NULLS FIRST, seq",
    )
    .await;
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn go_to_a_key_value_in_any_order() {
    let mut s = session().await;
    // pg_my_temp_schema() is set once the session creates its first temporary relation.
    sql(&mut s, "CREATE TEMP TABLE temp_schema_marker ()").await;
    let ns = schema(&mut s).await;
    sql(
        &mut s,
        "CREATE TEMP TABLE numeric_key (id bigint PRIMARY KEY, grp int, label text, tag text)",
    )
    .await;
    sql(&mut s, &format!("INSERT INTO numeric_key {ROWS}")).await;
    sql(&mut s, "CREATE TEMP TABLE composite_key (region text, seq int, tag text, PRIMARY KEY (region, seq))").await;
    sql(&mut s, "INSERT INTO composite_key SELECT (ARRAY['north','south','east'])[1 + g % 3], g, 'tag-' || g FROM generate_series(1, 30) g").await;
    let table = Table::describe(&mut s, &ns, "numeric_key").await.unwrap();
    let query = sorted(&[], 5, vec![]);
    let page = read(&mut s, &table, &query, PageRequest::Key("40")).await;
    assert_eq!(
        tags(&table, &page),
        ["tag-40", "tag-41", "tag-42", "tag-43", "tag-44"]
    );
    assert!(page.previous.is_some() && !page.at_start);
    let before = read(
        &mut s,
        &table,
        &query,
        PageRequest::Before(page.previous.as_ref().unwrap()),
    )
    .await;
    assert_eq!(
        tags(&table, &before),
        ["tag-35", "tag-36", "tag-37", "tag-38", "tag-39"]
    );
    // Descending by the key: the page starts at the value and continues downwards.
    let down = sorted(&[(1, true, false)], 3, vec![]);
    let page = read(&mut s, &table, &down, PageRequest::Key("40")).await;
    assert_eq!(tags(&table, &page), ["tag-40", "tag-39", "tag-38"]);
    // Another sort: the page starts at that row in the sort's order.
    let by_label = sorted(&[(3, false, false)], 4, vec![]);
    let truth = texts(
        sql(
            &mut s,
            "SELECT tag FROM numeric_key ORDER BY label NULLS LAST, id",
        )
        .await,
    );
    let at = truth.iter().position(|tag| tag == "tag-40").unwrap();
    let page = read(&mut s, &table, &by_label, PageRequest::Key("40")).await;
    assert_eq!(tags(&table, &page), truth[at..at + 4]);
    let after = read(
        &mut s,
        &table,
        &by_label,
        PageRequest::After(page.next.as_ref().unwrap()),
    )
    .await;
    assert_eq!(tags(&table, &after), truth[at + 4..at + 8]);
    // Past the last value, and no row equal to it in another order: an empty page.
    assert!(
        read(&mut s, &table, &query, PageRequest::Key("1000"))
            .await
            .rows
            .is_empty()
    );
    assert!(
        read(&mut s, &table, &by_label, PageRequest::Key("1000"))
            .await
            .rows
            .is_empty()
    );
    // The database parses the value and reports its own error.
    let error = table
        .browse(&mut s, &query, PageRequest::Key("forty"), query.limit, None)
        .await
        .unwrap_err();
    assert_eq!(error.sqlstate(), Some("22P02"));
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);
    // A composite key goes to the first key column's value.
    let table = Table::describe(&mut s, &ns, "composite_key").await.unwrap();
    let page = read(
        &mut s,
        &table,
        &sorted(&[], 3, vec![]),
        PageRequest::Key("north"),
    )
    .await;
    assert_eq!(tags(&table, &page), ["tag-3", "tag-6", "tag-9"]);
    // Tables without a key have no key to go to.
    sql(&mut s, "CREATE TEMP TABLE no_key (id int, tag text)").await;
    let table = Table::describe(&mut s, &ns, "no_key").await.unwrap();
    assert!(matches!(
        table
            .browse(&mut s, &query, PageRequest::Key("1"), query.limit, None)
            .await,
        Err(TableError::Unsupported)
    ));
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn tables_without_a_key_page_by_ctid_and_views_by_offset() {
    let mut s = session().await;
    // pg_my_temp_schema() is set once the session creates its first temporary relation.
    sql(&mut s, "CREATE TEMP TABLE temp_schema_marker ()").await;
    let ns = schema(&mut s).await;
    // Wide rows over many blocks, with duplicates and a sparse middle after a delete.
    sql(
        &mut s,
        "CREATE TEMP TABLE no_key (id int, grp int, tag text, pad text)",
    )
    .await;
    sql(&mut s, "INSERT INTO no_key SELECT g % 50, CASE WHEN g % 5 = 0 THEN NULL ELSE g % 7 END, 'tag-' || g, repeat('x', 300) FROM generate_series(1, 2000) g").await;
    sql(&mut s, "DELETE FROM no_key WHERE substr(tag, 5)::int BETWEEN 200 AND 1900 AND substr(tag, 5)::int % 97 <> 0").await;
    let table = Table::describe(&mut s, &ns, "no_key").await.unwrap();
    let query = sorted(&[], 7, vec![]);
    let first = read(&mut s, &table, &query, PageRequest::First).await;
    assert_eq!(first.paging, Paging::RowId);
    // Never analyzed: no estimate.
    assert_eq!(first.estimate, None);
    check(
        &mut s,
        &table,
        &query,
        "SELECT tag FROM no_key ORDER BY ctid",
    )
    .await;
    check(
        &mut s,
        &table,
        &sorted(&[], 200, vec![]),
        "SELECT tag FROM no_key ORDER BY ctid",
    )
    .await;
    check(
        &mut s,
        &table,
        &sorted(&[(2, true, true)], 9, vec![]),
        "SELECT tag FROM no_key ORDER BY grp DESC NULLS FIRST, ctid",
    )
    .await;
    let filter = TableFilter {
        column: 1,
        operator: FilterOperator::Eq,
        value: Some(Value::Int64("3".into())),
    };
    check(
        &mut s,
        &table,
        &sorted(&[], 2, vec![filter]),
        "SELECT tag FROM no_key WHERE id = 3 ORDER BY ctid",
    )
    .await;
    sql(&mut s, "ANALYZE no_key").await;
    let first = read(&mut s, &table, &query, PageRequest::First).await;
    let rows = texts(sql(&mut s, "SELECT count(*)::text FROM no_key").await)[0]
        .parse::<u64>()
        .unwrap();
    let estimate = first.estimate.expect("estimate after ANALYZE");
    assert!(
        estimate.abs_diff(rows) <= rows / 10 + 5,
        "{estimate} for {rows}"
    );
    let filter = TableFilter {
        column: 2,
        operator: FilterOperator::IsNull,
        value: None,
    };
    let filtered = read(
        &mut s,
        &table,
        &sorted(&[], 7, vec![filter]),
        PageRequest::First,
    )
    .await;
    assert!(filtered.estimate.is_some_and(|value| value < estimate));
    // A view has no key and no ctid: Next and Previous by offset, no Last without a count.
    sql(&mut s, "CREATE TEMP VIEW numbered AS SELECT g AS id, 'tag-' || g AS tag FROM generate_series(1, 40) g").await;
    let view = Table::describe(&mut s, &ns, "numbered").await.unwrap();
    let query = sorted(&[], 6, vec![]);
    let mut page = read(&mut s, &view, &query, PageRequest::First).await;
    assert_eq!(page.paging, Paging::Offset);
    assert_eq!(page.estimate, None);
    let mut seen = tags(&view, &page);
    while let Some(next) = page.next.take() {
        page = read(&mut s, &view, &query, PageRequest::After(&next)).await;
        seen.extend(tags(&view, &page));
    }
    assert_eq!(seen.len(), 40);
    let before = read(
        &mut s,
        &view,
        &query,
        PageRequest::Before(page.previous.as_ref().unwrap()),
    )
    .await;
    assert_eq!(tags(&view, &before), seen[30..36]);
    assert!(matches!(
        view.browse(&mut s, &query, PageRequest::Last, query.limit, None)
            .await,
        Err(TableError::Unsupported)
    ));
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn a_stopped_read_is_cancelled_on_the_server_and_keeps_the_session() {
    let mut s = session().await;
    // pg_my_temp_schema() is set once the session creates its first temporary relation.
    sql(&mut s, "CREATE TEMP TABLE temp_schema_marker ()").await;
    let ns = schema(&mut s).await;
    sql(
        &mut s,
        "CREATE TEMP TABLE slow_source (id int PRIMARY KEY, tag text)",
    )
    .await;
    sql(
        &mut s,
        "INSERT INTO slow_source SELECT g, 'tag-' || g FROM generate_series(1, 400) g",
    )
    .await;
    // Sorting a volatile column reads every row first: about 20 seconds.
    sql(
        &mut s,
        "CREATE TEMP VIEW slow AS SELECT id, tag, pg_sleep(0.05)::text AS pause FROM slow_source",
    )
    .await;
    let view = Table::describe(&mut s, &ns, "slow").await.unwrap();
    let query = sorted(&[(1, true, false)], 10, vec![]);
    let (stop, receiver) = tokio::sync::watch::channel(false);
    let started = std::time::Instant::now();
    let stopper = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        stop.send_replace(true);
        stop
    });
    let error = view
        .browse(
            &mut s,
            &query,
            PageRequest::First,
            query.limit,
            Some(receiver),
        )
        .await
        .unwrap_err();
    let _stop = stopper.await.unwrap();
    match &error {
        TableError::Native(native) => {
            assert_eq!(native.operation_state(), OperationState::Cancelled)
        }
        other => panic!("{other:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);
    // The same backend answers the next read: the server ended the cancelled statement.
    let table = Table::describe(&mut s, &ns, "slow_source").await.unwrap();
    assert_eq!(
        read(&mut s, &table, &sorted(&[], 3, vec![]), PageRequest::First)
            .await
            .rows
            .len(),
        3
    );
    s.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn a_typed_page_number_has_no_row_stop() {
    let mut s = session().await;
    sql(&mut s, "CREATE TEMP TABLE temp_schema_marker ()").await;
    let ns = schema(&mut s).await;
    sql(
        &mut s,
        "CREATE TEMP TABLE deep (id bigint PRIMARY KEY, tag text)",
    )
    .await;
    sql(
        &mut s,
        "INSERT INTO deep SELECT g, 'tag-' || g FROM generate_series(1, 600001) g",
    )
    .await;
    let table = Table::describe(&mut s, &ns, "deep").await.unwrap();
    let query = sorted(&[], 7, vec![]);
    // Past the old 500,000-row stop, in key order.
    let page = read(&mut s, &table, &query, PageRequest::Seek(550_000)).await;
    assert_eq!(tags(&table, &page)[0], "tag-550001");
    assert!(!page.at_start && page.previous.is_some() && page.next.is_some());
    // The last, short page and a page past the end.
    let page = read(&mut s, &table, &query, PageRequest::Seek(599_998)).await;
    assert_eq!(
        tags(&table, &page),
        ["tag-599999", "tag-600000", "tag-600001"]
    );
    assert!(page.next.is_none());
    let page = read(&mut s, &table, &query, PageRequest::Seek(700_000)).await;
    assert!(page.rows.is_empty());
    // PostgreSQL's OFFSET is a bigint.
    assert!(matches!(
        table
            .browse(
                &mut s,
                &query,
                PageRequest::Seek(usize::MAX),
                query.limit,
                None
            )
            .await,
        Err(TableError::Unsupported)
    ));
    // A stop chosen before the read leaves the session as it was.
    let (_stop, receiver) = tokio::sync::watch::channel(true);
    assert!(
        table
            .browse(
                &mut s,
                &query,
                PageRequest::Seek(550_000),
                query.limit,
                Some(receiver)
            )
            .await
            .is_err()
    );
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);
    assert_eq!(
        read(&mut s, &table, &query, PageRequest::Seek(550_000))
            .await
            .rows
            .len(),
        7
    );
    s.close().await.unwrap();
}

/// Rows of the view `gated` wait for advisory lock `lock`, which a second session holds.
/// Each test takes its own lock, so the tests can run at the same time.
async fn gated(s: &mut Session, lock: u32) -> (String, Session) {
    sql(s, "CREATE TEMP TABLE temp_schema_marker ()").await;
    let ns = schema(s).await;
    sql(
        s,
        "CREATE TEMP TABLE gated_source (id int PRIMARY KEY, tag text)",
    )
    .await;
    sql(s, "INSERT INTO gated_source VALUES (1, 'one')").await;
    sql(
        s,
        &format!(
            "CREATE TEMP VIEW gated AS SELECT id, tag FROM gated_source \
             WHERE pg_catalog.pg_advisory_xact_lock_shared({lock})::pg_catalog.text IS NOT NULL"
        ),
    )
    .await;
    let mut holder = session().await;
    sql(
        &mut holder,
        &format!("SELECT pg_catalog.pg_advisory_lock({lock})::pg_catalog.text"),
    )
    .await;
    (ns, holder)
}

/// Backends waiting for advisory lock `lock`.
async fn waiting(holder: &mut Session, lock: u32) -> String {
    match &sql(
        holder,
        &format!(
            "SELECT pg_catalog.count(*)::pg_catalog.text FROM pg_catalog.pg_locks \
             WHERE locktype = 'advisory' AND objid = {lock} AND NOT granted"
        ),
    )
    .await[0][0]
    {
        Value::Text(count) => count.clone(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture; takes about 2.5 minutes"]
async fn a_read_nobody_can_stop_ends_at_its_deadline_and_is_cancelled_on_the_server() {
    let mut s = session().await;
    let (ns, mut holder) = gated(&mut s, 4242).await;
    let view = Table::describe(&mut s, &ns, "gated").await.unwrap();
    let query = sorted(&[], 10, vec![]);

    // A count whose stop nobody can set: 25 seconds, then a cancel on the server.
    let (gone, unstoppable) = tokio::sync::watch::channel(false);
    drop(gone);
    let started = std::time::Instant::now();
    let error = view.count(&mut s, &query, unstoppable).await.unwrap_err();
    let elapsed = started.elapsed();
    // As before tonight: the server cancelled it (57014), nothing still waits for the
    // lock, and the confirmed cancel left the session idle and usable.
    assert_eq!(error.sqlstate(), Some("57014"), "{error:?}");
    assert!(
        elapsed >= Duration::from_secs(25) && elapsed < Duration::from_secs(33),
        "{elapsed:?}"
    );
    assert_eq!(waiting(&mut holder, 4242).await, "0");
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);

    // A page read with no stop: 120 seconds per statement, then a cancel on the server.
    let started = std::time::Instant::now();
    let error = view
        .browse(&mut s, &query, PageRequest::First, query.limit, None)
        .await
        .unwrap_err();
    let elapsed = started.elapsed();
    // As before tonight: cancelled on the server, and the session retired.
    assert_eq!(error.sqlstate(), Some("57014"), "{error:?}");
    assert!(
        elapsed >= Duration::from_secs(120) && elapsed < Duration::from_secs(128),
        "{elapsed:?}"
    );
    assert_eq!(waiting(&mut holder, 4242).await, "0");
    assert_eq!(s.transaction_status(), TransactionStatus::Unknown);
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture; takes about 2.5 minutes"]
async fn a_read_whose_stop_goes_away_keeps_the_unstoppable_deadline_from_then_on() {
    let mut s = session().await;
    let (ns, mut holder) = gated(&mut s, 4243).await;
    let view = Table::describe(&mut s, &ns, "gated").await.unwrap();
    let query = sorted(&[], 10, vec![]);
    // The sender goes away 3 seconds into the read, while the statement waits.
    let drop_later = |sender: tokio::sync::watch::Sender<bool>| async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        drop(sender);
        std::time::Instant::now()
    };

    // A count: 25 seconds from then on, then a cancel on the server.
    let (sender, stop) = tokio::sync::watch::channel(false);
    let (result, dropped) = tokio::join!(view.count(&mut s, &query, stop), drop_later(sender));
    let since = dropped.elapsed();
    let error = result.unwrap_err();
    assert_eq!(error.sqlstate(), Some("57014"), "{error:?}");
    assert!(
        since >= Duration::from_secs(25) && since < Duration::from_secs(33),
        "{since:?}"
    );
    assert_eq!(waiting(&mut holder, 4243).await, "0");
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);

    // A page read: 120 seconds from then on, then a cancel on the server. The read was
    // stoppable when it started, so a confirmed cancel keeps the session.
    let (sender, stop) = tokio::sync::watch::channel(false);
    let read = view.browse(&mut s, &query, PageRequest::First, query.limit, Some(stop));
    let (result, dropped) = tokio::join!(read, drop_later(sender));
    let since = dropped.elapsed();
    let error = result.unwrap_err();
    assert_eq!(error.sqlstate(), Some("57014"), "{error:?}");
    assert!(
        since >= Duration::from_secs(120) && since < Duration::from_secs(128),
        "{since:?}"
    );
    assert_eq!(waiting(&mut holder, 4243).await, "0");
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);
}
