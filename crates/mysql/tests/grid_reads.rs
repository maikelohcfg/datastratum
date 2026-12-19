//! Table Data reads in both directions, by key and with server-side cancel.
//!
//! Runs against the MySQL or MariaDB service of `scripts/fixtures/manage.py`:
//!
//! ```sh
//! DS_GRID_FAMILY=mysql DS_GRID_PORT=13306 DS_GRID_SECRET=fixtures/.local/mysql-owner \
//!   cargo test -p datastratum-mysql --test grid_reads -- --ignored --test-threads=1
//! ```
use datastratum_core::{FilterOperator, TableFilter, TableQuery, TableSort, Value};
use datastratum_mysql::{
    CatalogObject, Family, MysqlConnection, Packets, TableFailure, TableGridRead, TablePage,
};
use mysql_async::prelude::Queryable;
use std::{env, fs, time::Instant};
use tokio::time::{Duration, sleep};

type Rows = Vec<Vec<Option<Value>>>;

struct Fixture {
    family: Family,
    port: u16,
    secret: String,
}

impl Fixture {
    fn from_env() -> Self {
        let family = match env::var("DS_GRID_FAMILY").unwrap().as_str() {
            "mysql" => Family::Mysql,
            "mariadb" => Family::Mariadb,
            other => panic!("unknown family {other}"),
        };
        let secret = fs::read_to_string(env::var("DS_GRID_SECRET").unwrap()).unwrap();
        Self {
            family,
            port: env::var("DS_GRID_PORT").unwrap().parse().unwrap(),
            secret: secret.trim_end().to_owned(),
        }
    }

    async fn client(&self) -> MysqlConnection {
        MysqlConnection::connect_saved(
            self.family,
            "127.0.0.1",
            self.port,
            "datastratum_fixture",
            "root",
            Some(self.secret.as_bytes()),
            false,
            None,
            None,
            Packets::Editor,
        )
        .await
        .unwrap()
    }

    async fn admin(&self, statements: &[String]) {
        let opts = mysql_async::OptsBuilder::default()
            .ip_or_hostname("127.0.0.1")
            .tcp_port(self.port)
            .user(Some("root"))
            .pass(Some(self.secret.clone()))
            .db_name(Some("datastratum_fixture"));
        let mut conn = mysql_async::Conn::new(opts).await.unwrap();
        for statement in statements {
            conn.query_drop(statement).await.unwrap();
        }
        conn.disconnect().await.unwrap();
    }
}

fn table(name: &str) -> CatalogObject {
    CatalogObject {
        name: name.into(),
        object_type: "BASE TABLE".into(),
        engine: Some("InnoDB".into()),
    }
}

fn query(limit: u16, order: &[(i16, bool, bool)], filters: Vec<TableFilter>) -> TableQuery {
    TableQuery {
        limit,
        order: order
            .iter()
            .map(|&(column, descending, nulls_first)| TableSort {
                column,
                descending,
                nulls_first,
            })
            .collect(),
        filters,
    }
}

async fn read(
    client: &mut MysqlConnection,
    object: &CatalogObject,
    query: &TableQuery,
    read: TableGridRead<'_>,
) -> TablePage {
    client
        .table_grid_read(object, query, read, None, query.limit.into(), None)
        .await
        .unwrap()
}

/// Every row reached with Next from the first page.
async fn forward(client: &mut MysqlConnection, object: &CatalogObject, query: &TableQuery) -> Rows {
    let mut page = read(client, object, query, TableGridRead::First).await;
    assert!(page.grid_previous.is_none());
    let mut rows = page.rows.clone();
    while let Some(next) = page.grid_next.clone() {
        page = read(client, object, query, TableGridRead::After(&next)).await;
        assert!(
            page.grid_previous.is_some(),
            "a later page must offer Previous"
        );
        rows.extend(page.rows.clone());
    }
    rows
}

/// Every row reached with Previous from Last, in the filtered order.
async fn backward(
    client: &mut MysqlConnection,
    object: &CatalogObject,
    query: &TableQuery,
) -> Rows {
    let mut page = read(client, object, query, TableGridRead::Last).await;
    assert!(page.grid_next.is_none(), "Last has no next page");
    let mut pages = vec![page.rows.clone()];
    while let Some(previous) = page.grid_previous.clone() {
        page = read(client, object, query, TableGridRead::Before(&previous)).await;
        assert!(page.grid_next.is_some(), "an earlier page must offer Next");
        pages.push(page.rows.clone());
    }
    pages.into_iter().rev().flatten().collect()
}

/// The tests rebuild the same tables, so they run one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn setup(fixture: &Fixture) {
    let numbers = (1..=1037)
        .map(|id| {
            let v = if id % 7 == 0 {
                "NULL".to_owned()
            } else {
                (id % 13).to_string()
            };
            format!("({id},{v},'s{}')", id % 5)
        })
        .collect::<Vec<_>>()
        .join(",");
    let composite = (0..600)
        .map(|n| {
            let c = if n % 9 == 0 {
                "NULL".to_owned()
            } else {
                (n % 4).to_string()
            };
            format!(
                "({},'{}',{c})",
                n / 7,
                ["b", "A", "a", "é", "z", "Z", "ä"][n % 7]
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let keyless = (0..523)
        .map(|n| {
            let v = if n % 11 == 0 {
                "NULL".to_owned()
            } else {
                (n % 17).to_string()
            };
            format!("({v},'t{}')", n % 3)
        })
        .collect::<Vec<_>>()
        .join(",");
    fixture
        .admin(&[
            "DROP VIEW IF EXISTS grid_slow".into(),
            "DROP TABLE IF EXISTS grid_num, grid_uuid, grid_comp, grid_nokey".into(),
            "CREATE TABLE grid_num (id BIGINT PRIMARY KEY, v INT NULL, s VARCHAR(8) NOT NULL) ENGINE=InnoDB".into(),
            format!("INSERT INTO grid_num VALUES {numbers}"),
            "CREATE TABLE grid_uuid (id CHAR(36) CHARACTER SET ascii PRIMARY KEY, n INT NOT NULL) ENGINE=InnoDB".into(),
            "INSERT INTO grid_uuid SELECT UUID(), id FROM grid_num WHERE id <= 433".into(),
            "CREATE TABLE grid_comp (a INT NOT NULL, b VARCHAR(4) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL, c INT NULL, PRIMARY KEY (a, b)) ENGINE=InnoDB".into(),
            format!("INSERT IGNORE INTO grid_comp VALUES {composite}"),
            "CREATE TABLE grid_nokey (v INT NULL, t VARCHAR(8) NOT NULL) ENGINE=InnoDB".into(),
            format!("INSERT INTO grid_nokey VALUES {keyless}"),
            "CREATE VIEW grid_slow AS SELECT id, SLEEP(0.2) AS pause FROM grid_num WHERE id <= 70".into(),
        ])
        .await;
}

#[tokio::test]
#[ignore = "requires the manage.py MySQL or MariaDB fixture"]
async fn reads_in_both_directions() {
    let fixture = Fixture::from_env();
    let _serial = SERIAL.lock().await;
    setup(&fixture).await;
    let mut client = fixture.client().await;
    let greater = |column: i16, value: &str| TableFilter {
        column,
        operator: FilterOperator::Gt,
        value: Some(Value::Int64(value.into())),
    };
    let cases: Vec<(&str, TableQuery, usize)> = vec![
        ("grid_num", query(100, &[], vec![]), 1037),
        ("grid_num", query(7, &[(1, true, false)], vec![]), 1037),
        ("grid_num", query(50, &[(1, false, true)], vec![]), 1037),
        (
            "grid_num",
            query(64, &[(2, false, false), (1, true, true)], vec![]),
            1037,
        ),
        (
            "grid_num",
            query(33, &[(1, true, false)], vec![greater(1, "3")]),
            0,
        ),
        ("grid_uuid", query(40, &[], vec![]), 433),
        ("grid_uuid", query(40, &[(1, true, false)], vec![]), 433),
        ("grid_comp", query(25, &[], vec![]), 0),
        (
            "grid_comp",
            query(25, &[(2, true, true), (1, false, false)], vec![]),
            0,
        ),
        ("grid_nokey", query(30, &[], vec![]), 523),
        ("grid_nokey", query(30, &[(0, true, false)], vec![]), 523),
    ];
    for (name, query, expected) in cases {
        let object = table(name);
        let started = Instant::now();
        let ahead = forward(&mut client, &object, &query).await;
        let behind = backward(&mut client, &object, &query).await;
        assert_eq!(ahead, behind, "{name} {query:?}");
        let count = client
            .table_grid_count(&object, &query, None, None)
            .await
            .unwrap();
        assert_eq!(ahead.len() as u64, count, "{name} {query:?}");
        if expected > 0 {
            assert_eq!(ahead.len(), expected);
        }
        // Seek lands where Next would.
        let skip = ahead.len() / 2;
        let page = read(&mut client, &object, &query, TableGridRead::Seek(skip)).await;
        let end = (skip + usize::from(query.limit)).min(ahead.len());
        assert_eq!(page.rows, ahead[skip..end], "{name} seek");
        assert!(page.grid_previous.is_some());
        // Previous from a sought page returns the rows just before it.
        let previous = page.grid_previous.clone().unwrap();
        let before = read(
            &mut client,
            &object,
            &query,
            TableGridRead::Before(&previous),
        )
        .await;
        let from = skip.saturating_sub(usize::from(query.limit));
        assert_eq!(before.rows, ahead[from..skip], "{name} before seek");
        eprintln!(
            "{name}: {} rows checked in {:?}",
            ahead.len(),
            started.elapsed()
        );
    }
}

#[tokio::test]
#[ignore = "requires the manage.py MySQL or MariaDB fixture"]
async fn goes_to_a_key() {
    let fixture = Fixture::from_env();
    let _serial = SERIAL.lock().await;
    setup(&fixture).await;
    let mut client = fixture.client().await;
    let object = table("grid_num");
    let sorted = query(20, &[(1, true, false)], vec![]);
    let all = forward(&mut client, &object, &sorted).await;
    let target = Value::Int64("500".into());
    let at = all
        .iter()
        .position(|row| row[0].as_ref() == Some(&target))
        .unwrap();
    let page = read(
        &mut client,
        &object,
        &sorted,
        TableGridRead::Key(std::slice::from_ref(&target)),
    )
    .await;
    assert_eq!(page.rows, all[at..at + 20]);
    let previous = page.grid_previous.clone().expect("rows precede key 500");
    let before = read(
        &mut client,
        &object,
        &sorted,
        TableGridRead::Before(&previous),
    )
    .await;
    assert_eq!(before.rows, all[at - 20..at]);
    // The first row in the order has nothing before it.
    let first = all[0][0].clone().unwrap();
    let page = read(
        &mut client,
        &object,
        &sorted,
        TableGridRead::Key(std::slice::from_ref(&first)),
    )
    .await;
    assert!(page.grid_previous.is_none());
    assert_eq!(page.rows, all[..20]);
    // A key outside the filter or the table reads no rows.
    let missing = read(
        &mut client,
        &object,
        &sorted,
        TableGridRead::Key(&[Value::Int64("999999".into())]),
    )
    .await;
    assert!(missing.rows.is_empty() && missing.grid_next.is_none());
    // A composite key with a binary text component.
    let object = table("grid_comp");
    let plain = query(10, &[(2, false, true)], vec![]);
    let all = forward(&mut client, &object, &plain).await;
    let key = [Value::Int64("40".into()), Value::Text("é".into())];
    let at = all
        .iter()
        .position(|row| row[0].as_ref() == Some(&key[0]) && row[1].as_ref() == Some(&key[1]))
        .unwrap();
    let page = read(&mut client, &object, &plain, TableGridRead::Key(&key)).await;
    assert_eq!(page.rows, all[at..(at + 10).min(all.len())]);
    // Keyless tables have no key to go to.
    let error = client
        .table_grid_read(
            &table("grid_nokey"),
            &plain,
            TableGridRead::Key(&key),
            None,
            10,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind, TableFailure::Invalid);
}

#[tokio::test]
#[ignore = "requires the manage.py MySQL or MariaDB fixture"]
async fn cancels_a_slow_read_on_the_server() {
    let fixture = Fixture::from_env();
    let _serial = SERIAL.lock().await;
    setup(&fixture).await;
    let mut client = fixture.client().await;
    let cancel = client.table_cancel_handle();
    let view = CatalogObject {
        name: "grid_slow".into(),
        object_type: "VIEW".into(),
        engine: None,
    };
    let slow = query(100, &[], vec![]);
    let operation = uuid::Uuid::new_v4();
    cancel.arm(operation).unwrap();
    let started = Instant::now();
    let (result, requested) = tokio::join!(
        client.table_grid_read(
            &view,
            &slow,
            TableGridRead::First,
            None,
            100,
            Some((&cancel, operation)),
        ),
        async {
            sleep(Duration::from_millis(1500)).await;
            cancel.request(operation).await
        }
    );
    assert!(requested.unwrap(), "the cancel reached the running read");
    let error = match result {
        Ok(_) => panic!("the read finished before it was cancelled"),
        Err(error) => error,
    };
    assert_eq!(error.kind, TableFailure::Cancelled, "{error:?}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    // The session stays usable after a cancelled read.
    let page = read(
        &mut client,
        &table("grid_num"),
        &query(10, &[], vec![]),
        TableGridRead::Last,
    )
    .await;
    assert_eq!(page.rows.len(), 10);
    // A read longer than the old 10-second deadline completes when nobody cancels it.
    let operation = uuid::Uuid::new_v4();
    cancel.arm(operation).unwrap();
    let started = Instant::now();
    let page = client
        .table_grid_read(
            &view,
            &query(60, &[], vec![]),
            TableGridRead::First,
            None,
            60,
            Some((&cancel, operation)),
        )
        .await
        .unwrap();
    assert_eq!(page.rows.len(), 60);
    assert!(started.elapsed() > Duration::from_secs(10));
    // The estimate is about the table, not the view.
    let estimate = client
        .table_grid_estimate(&table("grid_num"))
        .await
        .unwrap();
    assert!(estimate.is_some_and(|rows| rows > 0), "{estimate:?}");
    assert_eq!(client.table_grid_estimate(&view).await.unwrap(), None);
    if fixture.family == Family::Mysql {
        // The estimate turns MySQL's statistics cache off for its own read
        // only: no open session, this one included, keeps it off.
        let mut probe = mysql_async::Conn::new(
            mysql_async::OptsBuilder::default()
                .ip_or_hostname("127.0.0.1")
                .tcp_port(fixture.port)
                .user(Some("root"))
                .pass(Some(fixture.secret.clone())),
        )
        .await
        .unwrap();
        let off: Option<u64> = probe
            .query_first(
                "SELECT COUNT(*) FROM performance_schema.variables_by_thread
                 WHERE VARIABLE_NAME = 'information_schema_stats_expiry'
                   AND VARIABLE_VALUE = '0'",
            )
            .await
            .unwrap();
        probe.disconnect().await.unwrap();
        assert_eq!(off, Some(0), "a session kept the statistics cache off");
    }
}

/// The `n` column of each row.
fn numbers(rows: &Rows) -> Vec<i64> {
    rows.iter()
        .map(|row| match &row[0] {
            Some(Value::Int64(n)) => n.parse().unwrap(),
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires the manage.py MySQL or MariaDB fixture"]
async fn keyless_pages_cut_by_bytes_keep_the_rows_next_to_the_boundary() {
    let fixture = Fixture::from_env();
    let _serial = SERIAL.lock().await;
    setup(&fixture).await;
    // Sixteen TEXT cells of 12–16 KB a row: one wire page carries 62 rows and
    // the 8 MiB page about 37, so a page of 100 is cut short both ways.
    let columns = (1..=16).map(|c| format!("c{c} TEXT")).collect::<Vec<_>>();
    let values = (1..=16).map(|_| "REPEAT('x', w)").collect::<Vec<_>>();
    fixture
        .admin(&[
            "DROP TABLE IF EXISTS grid_wide".into(),
            format!(
                "CREATE TABLE grid_wide (n INT NOT NULL, {}) ENGINE=InnoDB",
                columns.join(", ")
            ),
            format!(
                "INSERT INTO grid_wide SELECT n, {} FROM (SELECT id AS n, 12000 + (id * 7 % 5) * 1000 AS w FROM grid_num WHERE id <= 200) s",
                values.join(", ")
            ),
        ])
        .await;
    let mut client = fixture.client().await;
    let wide = table("grid_wide");
    let q = query(100, &[], vec![]);
    let all: Vec<i64> = (1..=200).collect();
    assert_eq!(numbers(&forward(&mut client, &wide, &q).await), all);
    // Previous after walking forward: every page ends right before the page
    // it came from.
    let mut page = read(&mut client, &wide, &q, TableGridRead::First).await;
    while let Some(next) = page.grid_next.clone() {
        page = read(&mut client, &wide, &q, TableGridRead::After(&next)).await;
    }
    let mut pages = vec![numbers(&page.rows)];
    while let Some(previous) = page.grid_previous.clone() {
        let before = read(&mut client, &wide, &q, TableGridRead::Before(&previous)).await;
        assert!(before.rows.len() < 100, "a byte-limited page");
        let first = pages.last().unwrap()[0];
        assert_eq!(
            numbers(&before.rows).last().copied(),
            Some(first - 1),
            "the page ends next to the boundary"
        );
        pages.push(numbers(&before.rows));
        page = before;
    }
    assert_eq!(pages.into_iter().rev().flatten().collect::<Vec<_>>(), all);
    // Next after walking back from Last: every page starts right after the
    // page it came from.
    let mut page = read(&mut client, &wide, &q, TableGridRead::Last).await;
    while let Some(previous) = page.grid_previous.clone() {
        page = read(&mut client, &wide, &q, TableGridRead::Before(&previous)).await;
    }
    let mut rows = numbers(&page.rows);
    while let Some(next) = page.grid_next.clone() {
        let after = read(&mut client, &wide, &q, TableGridRead::After(&next)).await;
        assert_eq!(
            numbers(&after.rows).first().copied(),
            rows.last().map(|n| n + 1),
            "the page starts next to the boundary"
        );
        rows.extend(numbers(&after.rows));
        page = after;
    }
    assert_eq!(rows, all);
    fixture.admin(&["DROP TABLE grid_wide".into()]).await;
}

#[tokio::test]
#[ignore = "requires the manage.py MySQL or MariaDB fixture"]
async fn cancels_a_read_and_a_count_waiting_for_a_metadata_lock() {
    let fixture = Fixture::from_env();
    let _serial = SERIAL.lock().await;
    setup(&fixture).await;
    let admin = || {
        mysql_async::Conn::new(
            mysql_async::OptsBuilder::default()
                .ip_or_hostname("127.0.0.1")
                .tcp_port(fixture.port)
                .user(Some("root"))
                .pass(Some(fixture.secret.clone()))
                .db_name(Some("datastratum_fixture")),
        )
    };
    // An open transaction holds a shared metadata lock, and a pending ALTER
    // queues for the exclusive one. Every new statement on the table then
    // waits behind the ALTER.
    let mut holder = admin().await.unwrap();
    holder.query_drop("BEGIN").await.unwrap();
    holder
        .query_drop("SELECT * FROM grid_num LIMIT 1")
        .await
        .unwrap();
    let mut alter = admin().await.unwrap();
    let pending = tokio::spawn(async move {
        let result = alter
            .query_drop("ALTER TABLE grid_num ADD COLUMN waiting INT")
            .await;
        let _ = alter.disconnect().await;
        result
    });
    sleep(Duration::from_millis(500)).await;
    let mut client = fixture.client().await;
    let cancel = client.table_cancel_handle();
    let object = table("grid_num");
    let q = query(10, &[], vec![]);
    // A page read waits for the lock; Cancel reaches it on the server.
    let operation = uuid::Uuid::new_v4();
    cancel.arm(operation).unwrap();
    let started = Instant::now();
    let (result, requested) = tokio::join!(
        client.table_grid_read(
            &object,
            &q,
            TableGridRead::First,
            None,
            10,
            Some((&cancel, operation)),
        ),
        async {
            sleep(Duration::from_millis(1000)).await;
            // The read waits at its marked metadata-lock statement.
            let mut probe = admin().await.unwrap();
            let waiting: Option<u64> = probe
                .query_first(
                    "SELECT COUNT(*) FROM information_schema.PROCESSLIST
                     WHERE STATE = 'Waiting for table metadata lock'
                       AND INFO LIKE '/*ds_editor_%datastratum_table_lock%'",
                )
                .await
                .unwrap();
            probe.disconnect().await.unwrap();
            assert_eq!(waiting, Some(1), "the read waits for the lock");
            cancel.request(operation).await
        }
    );
    assert!(requested.unwrap(), "the cancel reached the waiting read");
    let Err(error) = result else {
        panic!("the read finished before it was cancelled");
    };
    assert_eq!(error.kind, TableFailure::Cancelled, "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    // So does a count.
    let operation = uuid::Uuid::new_v4();
    cancel.arm(operation).unwrap();
    let started = Instant::now();
    let (result, requested) = tokio::join!(
        client.table_grid_count(&object, &q, None, Some((&cancel, operation))),
        async {
            sleep(Duration::from_millis(1000)).await;
            cancel.request(operation).await
        }
    );
    assert!(requested.unwrap(), "the cancel reached the waiting count");
    let Err(error) = result else {
        panic!("the count finished before it was cancelled");
    };
    assert_eq!(error.kind, TableFailure::Cancelled, "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    // Once the transaction ends, the ALTER runs and the session reads again.
    holder.query_drop("ROLLBACK").await.unwrap();
    pending.await.unwrap().unwrap();
    holder.disconnect().await.unwrap();
    let page = read(&mut client, &object, &q, TableGridRead::First).await;
    assert_eq!(page.rows.len(), 10);
}

#[tokio::test]
#[ignore = "requires the manage.py MySQL or MariaDB fixture"]
async fn a_cancel_between_two_reads_of_one_operation_stops_the_second() {
    let fixture = Fixture::from_env();
    let _serial = SERIAL.lock().await;
    setup(&fixture).await;
    let mut client = fixture.client().await;
    let cancel = client.table_cancel_handle();
    let object = table("grid_num");
    let q = query(10, &[], vec![]);
    // The first read of the operation finishes and settles its slot.
    let operation = uuid::Uuid::new_v4();
    cancel.arm(operation).unwrap();
    let first = client
        .table_grid_read(
            &object,
            &q,
            TableGridRead::First,
            None,
            10,
            Some((&cancel, operation)),
        )
        .await
        .unwrap();
    assert_eq!(first.rows.len(), 10);
    // Cancel arrives while nothing is armed: nothing is sent to the server,
    // but the request is kept for this operation.
    assert!(!cancel.request(operation).await.unwrap());
    assert!(cancel.was_requested(operation));
    // The same operation armed again is refused before it reaches the server,
    // for a read and for a count.
    cancel.arm(operation).unwrap();
    let Err(error) = client
        .table_grid_read(
            &object,
            &q,
            TableGridRead::First,
            None,
            10,
            Some((&cancel, operation)),
        )
        .await
    else {
        panic!("the read ran after Cancel");
    };
    assert_eq!(error.kind, TableFailure::Cancelled, "{error:?}");
    cancel.arm(operation).unwrap();
    let Err(error) = client
        .table_grid_count(&object, &q, None, Some((&cancel, operation)))
        .await
    else {
        panic!("the count ran after Cancel");
    };
    assert_eq!(error.kind, TableFailure::Cancelled, "{error:?}");
    // A new operation on the same handle and session reads normally.
    let next = uuid::Uuid::new_v4();
    cancel.arm(next).unwrap();
    let page = client
        .table_grid_read(
            &object,
            &q,
            TableGridRead::First,
            None,
            10,
            Some((&cancel, next)),
        )
        .await
        .unwrap();
    assert_eq!(page.rows.len(), 10);
}
