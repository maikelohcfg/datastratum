//! Time Table Data on the large file from `scripts/fixtures/big/sqlite.py`.
//!
//! The steps call the same `Data` methods that `sqlite_table_open` and `sqlite_table_page`
//! (with a read token, and its `cancel_count` direction) call once the file session is
//! resolved. Set `DS_BIG_SQLITE` to the file's absolute path; `DS_BIG_SCALE` matches the
//! generator's `--scale`, and `DS_BIG_TABLES` (comma-separated) limits the run to some tables.
use super::*;
use datastratum_core::{
    FilterOperator, SqliteFileAccess, TableFilter, TableQuery, TableSort, Value,
};
use datastratum_sqlite::{Access, Intent, Selection};
use std::{sync::atomic::AtomicBool, time::Instant};

struct Step<'a> {
    table: &'a str,
    variant: &'a str,
}

impl Step<'_> {
    fn report(&self, step: &str, began: Instant, data: &Data, note: &str) {
        let s = &data.snapshot;
        let first = s
            .rows
            .first()
            .and_then(|row| row.values.first())
            .map(|value| match value {
                Some(Value::Int64(v) | Value::Text(v) | Value::Float(v)) => v.clone(),
                Some(other) => format!("{other:?}"),
                None => "—".into(),
            })
            .unwrap_or_default();
        let at = match (s.row_start, s.from_end) {
            (Some(start), _) => format!("row {}", start + 1),
            (None, true) => "last".into(),
            (None, false) => "unknown".into(),
        };
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            self.table,
            self.variant,
            step,
            began.elapsed().as_millis(),
            s.rows.len(),
            first,
            at,
            note
        );
    }
}

pub(super) fn snapshot(name: &str, version: i32) -> Snapshot {
    Snapshot {
        session_id: Uuid::nil().to_string(),
        request_id: Uuid::nil().to_string(),
        data_id: Uuid::new_v4().to_string(),
        object_name: name.into(),
        object_kind: SqliteObjectKind::Table,
        schema_version: version,
        access: SqliteFileAccess::ReadOnly,
        version: 0,
        columns: vec![],
        column_options: vec![],
        column_limit: table::TABLE_GRID_COLUMN_LIMIT,
        key_columns: vec![],
        rows: vec![],
        page: 1,
        row_start: Some(0),
        from_end: false,
        needs_read: true,
        estimate: None,
        row_count: None,
        has_next: false,
        has_previous: false,
        limited: false,
        read_only_reason: None,
        draft: None,
        receipt: None,
        read_error: None,
        query: TableQuery {
            limit: 100,
            ..Default::default()
        },
        can_delete: false,
        batch: datastratum_core::TableDraft {
            version: 0,
            changes: vec![],
        },
        batch_review: None,
        batch_receipt: None,
        batch_verification: None,
    }
}

async fn read(data: &mut Data, direction: Direction, query: Option<TableQuery>) -> Result<()> {
    data.read_query(direction, query, Some(Arc::new(AtomicBool::new(false))))
        .await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/fixtures/big/sqlite.py create"]
async fn big_tables() {
    let path = std::path::PathBuf::from(std::env::var("DS_BIG_SQLITE").unwrap());
    let scale: f64 = std::env::var("DS_BIG_SCALE").map_or(1.0, |s| s.parse().unwrap());
    let only = std::env::var("DS_BIG_TABLES").ok();
    let state = tempfile::tempdir().unwrap();
    let mut session = Selection::capture(&path, &state.path().join("private"), Intent::Open)
        .unwrap()
        .open(Access::ReadOnly)
        .unwrap();
    let listed = session.catalog_objects(None, 0).unwrap();
    println!("| Table | Order | Step | ms | Rows | First value | Position | Note |");
    println!("|---|---|---|---:|---:|---|---|---|");
    // (table, unindexed sort column, amount column)
    for (name, sort, amount) in [
        ("numeric_key", 1i16, 2i16),
        ("uuid_key", 1, 2),
        ("composite_key", 3, 3),
        ("no_key", 1, 2),
    ] {
        if only
            .as_deref()
            .is_some_and(|only| !only.split(',').any(|t| t == name))
        {
            continue;
        }
        let object = listed.items.iter().find(|o| o.name == name).unwrap();
        let client = session.open_table(listed.version, object).unwrap();
        let activity = journal(state.path().into()).await.unwrap();
        let selection = Uuid::new_v4();
        let audit = ReadActivity::open(activity, selection, 1).await.unwrap();
        let mut data = Data::new(snapshot(name, listed.version), client, audit, selection);
        let began = Instant::now();
        data.read(Direction::Refresh).await.unwrap();
        let estimate = data
            .snapshot
            .estimate
            .clone()
            .unwrap_or_else(|| "none".into());
        Step {
            table: name,
            variant: "key",
        }
        .report("open", began, &data, &format!("estimate {estimate}"));
        let variants = [
            ("key", vec![], vec![]),
            (
                "unindexed desc",
                vec![TableSort {
                    column: sort,
                    descending: true,
                    nulls_first: false,
                }],
                vec![],
            ),
            (
                "filter amount > 99900",
                vec![],
                vec![TableFilter {
                    column: amount,
                    operator: FilterOperator::Gt,
                    value: Some(Value::Int64("99900".into())),
                }],
            ),
        ];
        for (variant, order, filters) in variants {
            let step = Step {
                table: name,
                variant,
            };
            let query = TableQuery {
                limit: 100,
                order,
                filters,
            };
            let began = Instant::now();
            read(&mut data, Direction::Refresh, Some(query.clone()))
                .await
                .unwrap();
            let estimate = data
                .snapshot
                .estimate
                .clone()
                .unwrap_or_else(|| "none".into());
            step.report("first", began, &data, &format!("estimate {estimate}"));
            for (label, direction) in [
                ("next", Direction::Next),
                ("last", Direction::Last),
                ("previous", Direction::Previous),
            ] {
                if (label == "next" && !data.snapshot.has_next)
                    || (label == "previous" && !data.snapshot.has_previous)
                {
                    continue;
                }
                let began = Instant::now();
                read(&mut data, direction, None).await.unwrap();
                step.report(label, began, &data, "");
            }
            let matching = if variant.starts_with("filter") {
                10_000_000.0 * 0.00099
            } else {
                10_000_000.0
            };
            let middle = ((matching * scale / 2.0) as u32) / 100 * 100;
            let began = Instant::now();
            // A failed seek keeps the page before the last one, so Go to key
            // still starts deep in the table.
            let note = match read(&mut data, Direction::Seek(middle), None).await {
                Ok(()) => format!("offset {middle}"),
                Err(e) => format!("offset {middle}: {}", e.message),
            };
            step.report("seek middle", began, &data, &note);
            let keys = data.snapshot.key_columns.clone();
            if !keys.is_empty() {
                let row = data.snapshot.rows.first().cloned().unwrap();
                let key: Vec<Value> = keys
                    .iter()
                    .map(|&k| row.values[k].clone().unwrap())
                    .collect();
                let began = Instant::now();
                read(&mut data, Direction::GoToKey(key), None)
                    .await
                    .unwrap();
                let same = data.snapshot.rows.first().map(|r| &r.values) == Some(&row.values);
                step.report(
                    "go to key",
                    began,
                    &data,
                    if same {
                        "same first row"
                    } else {
                        "DIFFERENT first row"
                    },
                );
                if data.snapshot.has_next {
                    let began = Instant::now();
                    read(&mut data, Direction::Next, None).await.unwrap();
                    step.report("next (deep)", began, &data, "");
                }
            }
            let began = Instant::now();
            data.count(Arc::new(AtomicBool::new(false))).await.unwrap();
            let count = data.snapshot.row_count.clone().unwrap_or_default();
            step.report("exact count", began, &data, &format!("count {count}"));
        }
        // Cancel a full unindexed sort one second after it starts.
        let cancel = Arc::new(AtomicBool::new(false));
        let stopper = cancel.clone();
        let stop = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            stopper.store(true, std::sync::atomic::Ordering::SeqCst);
            Instant::now()
        });
        let query = TableQuery {
            limit: 100,
            order: vec![TableSort {
                column: amount,
                descending: false,
                nulls_first: false,
            }],
            filters: vec![],
        };
        let began = Instant::now();
        let outcome = data
            .read_query(Direction::Refresh, Some(query), Some(cancel))
            .await;
        let asked = stop.await.unwrap();
        let message = match &outcome {
            Ok(()) => "finished before the cancel".to_owned(),
            Err(e) => format!(
                "{} ms after Cancel: {}",
                asked.elapsed().as_millis(),
                e.message
            ),
        };
        Step {
            table: name,
            variant: "amount asc",
        }
        .report("cancel at 1 s", began, &data, &message);
        let began = Instant::now();
        read(
            &mut data,
            Direction::Refresh,
            Some(TableQuery {
                limit: 100,
                ..Default::default()
            }),
        )
        .await
        .unwrap();
        Step {
            table: name,
            variant: "key",
        }
        .report("after cancel", began, &data, "session still reads");
        data.close().await.unwrap();
    }
}
