//! Time Table Data on the large tables from `scripts/fixtures/big/mysql.py`.
//!
//! The steps call the same `Data` methods that `mysql_table_open`, `mysql_table_page`
//! (with a read token) and its `cancel_count` direction call once the saved profile is
//! resolved. Run it against the manage.py fixture with `DS_BIG_FAMILY`, `DS_BIG_PORT` and
//! `DS_BIG_SECRET` (the absolute path of the owner password file); `DS_BIG_SCALE` matches the
//! generator's `--scale`, and `DS_BIG_TABLES` (comma-separated) limits the run to some tables.
use super::*;
use datastratum_core::{FilterOperator, TableFilter, TableSort, Value};
use datastratum_mysql::{Family, Packets};
use std::time::Instant;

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
            .and_then(|row| row.first())
            .map(|value| match value {
                Some(
                    Value::Int64(v)
                    | Value::UInt64(v)
                    | Value::Text(v)
                    | Value::Decimal(v)
                    | Value::Uuid(v),
                ) => v.clone(),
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

fn table(name: &str) -> CatalogObject {
    CatalogObject {
        name: name.into(),
        object_type: "BASE TABLE".into(),
        engine: Some("InnoDB".into()),
    }
}

async fn read(
    data: &mut Data,
    obj: &CatalogObject,
    direction: Direction,
    query: Option<TableQuery>,
) -> Result<()> {
    let token = Uuid::new_v4();
    let cancel = data.client.as_ref().unwrap().table_cancel_handle();
    cancel.arm(token).unwrap();
    data.read_query(obj, direction, query, None, Some((&cancel, token)))
        .await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/fixtures/big/mysql.py create on the manage.py fixture"]
async fn big_tables() {
    let family = match std::env::var("DS_BIG_FAMILY").unwrap().as_str() {
        "mysql" => Family::Mysql,
        _ => Family::Mariadb,
    };
    let port = std::env::var("DS_BIG_PORT").unwrap().parse().unwrap();
    let secret = std::fs::read_to_string(std::env::var("DS_BIG_SECRET").unwrap()).unwrap();
    let only = std::env::var("DS_BIG_TABLES").ok();
    // The generator's --scale, and the numeric_key size: 50 million on MySQL, 10 million on MariaDB.
    let scale: f64 = std::env::var("DS_BIG_SCALE").map_or(1.0, |s| s.parse().unwrap());
    let big = if family == Family::Mysql {
        50_000_000.0
    } else {
        10_000_000.0
    };
    let state = tempfile::tempdir().unwrap();
    let connect = || {
        MysqlConnection::connect_saved(
            family,
            "127.0.0.1",
            port,
            "big",
            "root",
            Some(secret.trim_end().as_bytes()),
            false,
            None,
            None,
            Packets::Editor,
        )
    };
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
        let obj = table(name);
        let source = MysqlCatalogSource {
            connection_id: Uuid::nil().to_string(),
            connection_revision: 1,
            session_id: Uuid::nil().to_string(),
            database: "big".into(),
        };
        let activity = journal(state.path().into()).await.unwrap();
        let audit = ReadActivity::open(activity, Uuid::new_v4(), 1)
            .await
            .unwrap();
        let id = audit.session_id();
        let mut data = Data::new(source, id, &obj, connect().await.unwrap(), audit);
        let began = Instant::now();
        data.read_page(&obj, Direction::Refresh).await.unwrap();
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
                "filter amount > 999",
                vec![],
                vec![TableFilter {
                    column: amount,
                    operator: FilterOperator::Gt,
                    value: Some(Value::Decimal("999".into())),
                }],
            ),
        ];
        for (variant, order, filters) in variants {
            // A full sort of 50 million rows spills gigabytes of temporary files.
            if variant == "unindexed desc" && name == "numeric_key" && big > 10_000_000.0 {
                continue;
            }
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
            read(&mut data, &obj, Direction::Refresh, Some(query.clone()))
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
                read(&mut data, &obj, direction, None).await.unwrap();
                step.report(label, began, &data, "");
            }
            // Seek to the middle of the matching rows by offset, as the page box does.
            let rows = if name == "numeric_key" {
                big
            } else {
                10_000_000.0
            };
            let matching = if variant.starts_with("filter") {
                rows * 0.00099
            } else {
                rows
            };
            let middle = ((matching * scale / 2.0) as u32) / 100 * 100;
            let began = Instant::now();
            read(&mut data, &obj, Direction::Seek(middle), None)
                .await
                .unwrap();
            step.report("seek middle", began, &data, &format!("offset {middle}"));
            // Go to the key of the first row of that page, then continue deep in the table.
            let keys = data.snapshot.key_columns.clone();
            if !keys.is_empty() {
                let row = data.snapshot.rows.first().cloned().unwrap();
                let key: Vec<Value> = keys.iter().map(|&k| row[k].clone().unwrap()).collect();
                let began = Instant::now();
                read(&mut data, &obj, Direction::GoToKey(key), None)
                    .await
                    .unwrap();
                let same = data.snapshot.rows.first() == Some(&row);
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
                    read(&mut data, &obj, Direction::Next, None).await.unwrap();
                    step.report("next (deep)", began, &data, "");
                }
            }
            let token = Uuid::new_v4();
            let cancel = data.client.as_ref().unwrap().table_cancel_handle();
            cancel.arm(token).unwrap();
            let began = Instant::now();
            data.count(&obj, &cancel, token).await.unwrap();
            let count = data.snapshot.row_count.clone().unwrap_or_default();
            step.report("exact count", began, &data, &format!("count {count}"));
        }
        // Cancel a full unindexed sort one second after it starts.
        let token = Uuid::new_v4();
        let cancel = data.client.as_ref().unwrap().table_cancel_handle();
        cancel.arm(token).unwrap();
        let stopper = cancel.clone();
        let stop = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let asked = Instant::now();
            stopper.request(token).await.unwrap();
            asked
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
            .read_query(
                &obj,
                Direction::Refresh,
                Some(query),
                None,
                Some((&cancel, token)),
            )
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
            &obj,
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
