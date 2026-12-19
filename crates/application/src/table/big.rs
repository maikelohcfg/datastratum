//! Timings on the large tables of `scripts/fixtures/big/postgres.py`, through the same
//! `TableTab` calls the desktop's `table_page` command makes. Run one at a time:
//!
//! ```sh
//! python3 scripts/fixtures/manage.py exec -- /usr/bin/time -l cargo test --release -p datastratum-application \
//!   --features fixtures big_tables -- --ignored --nocapture --test-threads=1
//! ```
use super::*;
use crate::connection::{ConnectionMode, connect_from_environment};
use datastratum_activity::Journal;
use datastratum_core::{FilterOperator, TableFilter, TableSort, Value};
use std::time::Instant;

async fn tab(activity: &Activity, name: &str) -> Arc<TableTab> {
    let session = connect_from_environment(ConnectionMode::LoopbackFixture)
        .await
        .unwrap()
        .0;
    let owner = TableOwner {
        connection: Uuid::new_v4(),
        revision: 1,
        activity: activity.clone(),
        actor: Actor::Desktop,
        guard: None,
    };
    TableTab::open(session, owner, "big", name).await.unwrap()
}

fn first_value(page: &TableDataPage) -> String {
    match page.rows.first().map(|row| &row.values[0]) {
        Some(Value::Int64(text) | Value::Text(text) | Value::Uuid(text)) => text.clone(),
        Some(other) => format!("{other:?}"),
        None => "(none)".into(),
    }
}

struct Report(Vec<String>);
impl Report {
    async fn time<T>(
        &mut self,
        table: &str,
        shape: &str,
        step: &str,
        run: impl Future<Output = Result<T, TableDataError>>,
        describe: impl Fn(&T) -> String,
    ) -> T {
        let started = Instant::now();
        let result = run.await;
        let elapsed = started.elapsed();
        let result = result.unwrap_or_else(|error| panic!("{table} {shape} {step}: {error}"));
        let line = format!(
            "| {table} | {shape} | {step} | {:.0} | {} |",
            elapsed.as_secs_f64() * 1000.0,
            describe(&result)
        );
        println!("{line}");
        self.0.push(line);
        result
    }
}

fn summary(page: &TableDataPage) -> String {
    format!(
        "{} rows, first {}{}{}",
        page.rows.len(),
        first_value(page),
        page.estimate
            .as_ref()
            .map(|e| format!(", estimate {e}"))
            .unwrap_or_default(),
        page.paging
            .map(|p| format!(", paging {p:?}"))
            .unwrap_or_default()
    )
}

use std::future::Future;

#[tokio::test]
#[ignore = "requires the large tables of scripts/fixtures/big/postgres.py"]
async fn big_tables() {
    let directory = tempfile::tempdir().unwrap();
    let activity = Activity::new(Journal::open(&directory.path().join("activity.sqlite")).unwrap());
    let mut report = Report(Vec::new());
    println!("| Table | Order and filter | Step | ms | Result |\n|---|---|---|---:|---|");
    let tables: [(&str, &str, i16, i16); 4] = [
        ("numeric_key", "49990000", 2, 3),
        ("uuid_key", "f0000000-0000-0000-0000-000000000000", 2, 3),
        ("composite_key", "west", 4, 4),
        ("no_key", "", 2, 3),
    ];
    for (name, deep_key, sort_column, filter_column) in tables {
        let tab = tab(&activity, name).await;
        let default = TableQuery {
            limit: 100,
            ..TableQuery::default()
        };
        let sorted = TableQuery {
            order: vec![TableSort {
                column: sort_column,
                descending: true,
                nulls_first: false,
            }],
            ..default.clone()
        };
        let filtered = TableQuery {
            filters: vec![TableFilter {
                column: filter_column,
                operator: FilterOperator::Gt,
                value: Some(Value::Decimal("999.00".into())),
            }],
            ..default.clone()
        };
        let mut shapes = vec![
            ("default order", default.clone()),
            ("filter amount > 999", filtered),
        ];
        // A sort on an unindexed column sorts the whole table for every page.
        if name != "numeric_key" {
            shapes.insert(1, ("sort descending, unindexed", sorted.clone()));
        }
        for (shape, query) in shapes {
            let request = || Uuid::new_v4();
            let first = report
                .time(
                    name,
                    shape,
                    "first page",
                    tab.browse(request(), query.clone(), PageMove::First, 100),
                    summary,
                )
                .await;
            let last = report
                .time(
                    name,
                    shape,
                    "Last",
                    tab.browse(request(), query.clone(), PageMove::Last, 100),
                    summary,
                )
                .await;
            let mut page = last;
            for step in ["Previous from the end", "Previous again"] {
                let cursor = id(page.previous_cursor.as_ref().expect("previous"));
                page = report
                    .time(
                        name,
                        shape,
                        step,
                        tab.browse(request(), query.clone(), PageMove::Previous(cursor), 100),
                        summary,
                    )
                    .await;
            }
            let cursor = id(page.next_cursor.as_ref().expect("next"));
            report
                .time(
                    name,
                    shape,
                    "Next deep in the table",
                    tab.browse(request(), query.clone(), PageMove::Next(cursor), 100),
                    summary,
                )
                .await;
            if let Some(next) = &first.next_cursor {
                report
                    .time(
                        name,
                        shape,
                        "Next from the first page",
                        tab.browse(request(), query.clone(), PageMove::Next(id(next)), 100),
                        summary,
                    )
                    .await;
            }
            if !deep_key.is_empty() {
                let key = report
                    .time(
                        name,
                        shape,
                        "go to key deep in the table",
                        tab.browse(
                            request(),
                            query.clone(),
                            PageMove::Key(deep_key.into()),
                            100,
                        ),
                        summary,
                    )
                    .await;
                if let Some(next) = &key.next_cursor {
                    report
                        .time(
                            name,
                            shape,
                            "Next after go to key",
                            tab.browse(request(), query.clone(), PageMove::Next(id(next)), 100),
                            summary,
                        )
                        .await;
                }
            }
            report
                .time(
                    name,
                    shape,
                    "exact count",
                    tab.count(request(), query.clone()),
                    |page| page.row_count.clone().unwrap_or_default(),
                )
                .await;
        }
        // Cancel a slow read: the unindexed sort over the whole table, stopped after a second.
        let request = Uuid::new_v4();
        let stopper = {
            let tab = tab.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let sent = Instant::now();
                tab.cancel(request).ok();
                sent
            })
        };
        let started = Instant::now();
        let result = tab
            .browse(request, sorted.clone(), PageMove::First, 100)
            .await;
        let sent = stopper.await.unwrap();
        let line = format!(
            "| {name} | sort descending, unindexed | cancel after 1 s | {:.0} | returned {:.0} ms after Cancel: {} ; session {} |",
            started.elapsed().as_secs_f64() * 1000.0,
            sent.elapsed().as_secs_f64() * 1000.0,
            match &result {
                Ok(_) => "finished before the cancel".to_string(),
                Err(error) => error.to_string(),
            },
            if tab.available().await {
                "kept"
            } else {
                "closed"
            }
        );
        println!("{line}");
        report.0.push(line);
        tab.close().await.unwrap();
    }
}

/// A typed page number deep in the 50,000,000-row keyed table, which has no row stop,
/// and Cancel on one. Run alone:
///
/// ```sh
/// python3 scripts/fixtures/manage.py exec -- cargo test --release -p datastratum-application \
///   --features fixtures deep_page_number -- --ignored --nocapture
/// ```
#[tokio::test]
#[ignore = "requires numeric_key from scripts/fixtures/big/postgres.py"]
async fn deep_page_number() {
    let directory = tempfile::tempdir().unwrap();
    let activity = Activity::new(Journal::open(&directory.path().join("activity.sqlite")).unwrap());
    let mut report = Report(Vec::new());
    println!("| Table | Order and filter | Step | ms | Result |\n|---|---|---|---:|---|");
    let tab = tab(&activity, "numeric_key").await;
    let query = TableQuery {
        limit: 100,
        ..TableQuery::default()
    };
    for (step, offset) in [
        ("page 5,001 (offset 500,000)", 500_000),
        ("page 250,001 (offset 25,000,000)", 25_000_000),
        ("last page by number (offset 49,999,900)", 49_999_900),
        ("last page by number again", 49_999_900),
    ] {
        report
            .time(
                "numeric_key",
                "default order",
                step,
                tab.browse(Uuid::new_v4(), query.clone(), PageMove::Seek(offset), 100),
                summary,
            )
            .await;
    }
    let request = Uuid::new_v4();
    let stopper = {
        let tab = tab.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let sent = Instant::now();
            tab.cancel(request).ok();
            sent
        })
    };
    let started = Instant::now();
    let result = tab
        .browse(request, query.clone(), PageMove::Seek(49_999_900), 100)
        .await;
    let sent = stopper.await.unwrap();
    let available = tab.available().await;
    println!(
        "| numeric_key | default order | cancel page number after 0.5 s | {:.0} | returned {:.0} ms after Cancel: {} ; session {} |",
        started.elapsed().as_secs_f64() * 1000.0,
        sent.elapsed().as_secs_f64() * 1000.0,
        match &result {
            Ok(_) => "finished before the cancel".to_string(),
            Err(error) => error.to_string(),
        },
        if available { "kept" } else { "closed" }
    );
    // A run where the read finished before Cancel, or closed the session, is a failure.
    assert!(
        matches!(result, Err(TableDataError::Cancelled)),
        "the deep read was not cancelled: {:?}",
        result.map(|page| page.rows.len())
    );
    assert!(available, "Cancel closed the Data session");
    tab.close().await.unwrap();
}

fn id(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap()
}
