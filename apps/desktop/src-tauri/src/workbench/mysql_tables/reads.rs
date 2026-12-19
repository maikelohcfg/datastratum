//! Table Data reads through `Data` with a read token, as the window sends them.
//!
//! Runs against the MySQL or MariaDB service of `scripts/fixtures/manage.py`
//! with the same variables as `crates/mysql/tests/grid_reads.rs`:
//! `DS_GRID_FAMILY`, `DS_GRID_PORT` and `DS_GRID_SECRET`. Run those tests
//! first: they leave `grid_num`, with ids 1 to 1,037, in the fixture database.
use super::*;
use datastratum_core::Value;
use datastratum_mysql::{Family, Packets};

async fn read(data: &mut Data, obj: &CatalogObject, direction: Direction) -> Result<()> {
    let token = Uuid::new_v4();
    let cancel = data.client.as_ref().unwrap().table_cancel_handle();
    cancel.arm(token).unwrap();
    data.read_query(obj, direction, None, None, Some((&cancel, token)))
        .await
}

/// The first and last id of the page, and whether it has a previous page.
fn page(data: &Data) -> (i64, i64, bool) {
    let id = |row: &Vec<Option<Value>>| match &row[0] {
        Some(Value::Int64(id)) => id.parse().unwrap(),
        other => panic!("unexpected {other:?}"),
    };
    let rows = &data.snapshot.rows;
    let previous = data.page.as_ref().unwrap().grid_previous.is_some();
    (id(&rows[0]), id(rows.last().unwrap()), previous)
}

/// A Data tab on the fixture's `datastratum_fixture` database, without rows.
async fn fixture_data(obj: &CatalogObject, state: &tempfile::TempDir) -> Data {
    let family = match std::env::var("DS_GRID_FAMILY").unwrap().as_str() {
        "mysql" => Family::Mysql,
        _ => Family::Mariadb,
    };
    let port: u16 = std::env::var("DS_GRID_PORT").unwrap().parse().unwrap();
    let secret = std::fs::read_to_string(std::env::var("DS_GRID_SECRET").unwrap()).unwrap();
    let source = MysqlCatalogSource {
        connection_id: Uuid::nil().to_string(),
        connection_revision: 1,
        session_id: Uuid::nil().to_string(),
        database: "datastratum_fixture".into(),
    };
    let activity = journal(state.path().into()).await.unwrap();
    let audit = ReadActivity::open(activity, Uuid::new_v4(), 1)
        .await
        .unwrap();
    let id = audit.session_id();
    let client = MysqlConnection::connect_saved(
        family,
        "127.0.0.1",
        port,
        "datastratum_fixture",
        "root",
        Some(secret.trim_end().as_bytes()),
        false,
        None,
        None,
        Packets::Editor,
    )
    .await
    .unwrap();
    Data::new(source, id, obj, client, audit)
}

#[tokio::test]
#[ignore = "requires the manage.py MySQL or MariaDB fixture, after grid_reads"]
async fn previous_reaches_the_first_page_with_a_read_token() {
    let obj = CatalogObject {
        name: "grid_num".into(),
        object_type: "BASE TABLE".into(),
        engine: Some("InnoDB".into()),
    };
    let state = tempfile::tempdir().unwrap();
    let mut data = fixture_data(&obj, &state).await;
    data.read_page(&obj, Direction::Refresh).await.unwrap();
    let hundred = TableQuery {
        limit: 100,
        ..Default::default()
    };
    let token = Uuid::new_v4();
    let cancel = data.client.as_ref().unwrap().table_cancel_handle();
    cancel.arm(token).unwrap();
    data.read_query(
        &obj,
        Direction::Refresh,
        Some(hundred),
        None,
        Some((&cancel, token)),
    )
    .await
    .unwrap();
    // Last, then Previous until the first page. 1,037 rows are not a multiple
    // of 100, so the last Previous reaches a short page with nothing before
    // it and reads the first page again, with the same token armed again.
    read(&mut data, &obj, Direction::Last).await.unwrap();
    assert_eq!(page(&data), (938, 1037, true));
    let mut steps = 0;
    while page(&data).2 {
        read(&mut data, &obj, Direction::Previous).await.unwrap();
        steps += 1;
    }
    assert_eq!(steps, 10);
    assert_eq!(page(&data), (1, 100, false));
    assert_eq!(data.snapshot.row_start, Some(0));
    // Go to key, then Previous to the start.
    read(
        &mut data,
        &obj,
        Direction::GoToKey(vec![Value::Int64("30".into())]),
    )
    .await
    .unwrap();
    assert_eq!(page(&data), (30, 129, true));
    read(&mut data, &obj, Direction::Previous).await.unwrap();
    assert_eq!(page(&data), (1, 100, false));
    read(&mut data, &obj, Direction::Next).await.unwrap();
    assert_eq!(page(&data), (101, 200, true));
}

#[tokio::test]
#[ignore = "requires the manage.py MySQL or MariaDB fixture, after grid_reads"]
async fn a_slow_first_read_runs_past_the_old_limit_and_cancel_stops_it() {
    // `grid_slow` sleeps 0.2 s for each of its 70 rows, so its first page
    // takes about 14 s: past the 10 s limit the open's own read had.
    let obj = CatalogObject {
        name: "grid_slow".into(),
        object_type: "VIEW".into(),
        engine: None,
    };
    let state = tempfile::tempdir().unwrap();
    let mut data = fixture_data(&obj, &state).await;
    assert!(data.snapshot.needs_read && data.snapshot.rows.is_empty());
    let token = Uuid::new_v4();
    let cancel = data.client.as_ref().unwrap().table_cancel_handle();
    cancel.arm(token).unwrap();
    let began = std::time::Instant::now();
    let (outcome, requested) = tokio::join!(
        data.read_query(&obj, Direction::Refresh, None, None, Some((&cancel, token))),
        async {
            tokio::time::sleep(std::time::Duration::from_secs(11)).await;
            cancel.request(token).await
        }
    );
    assert!(requested.unwrap(), "the cancel reached the server");
    outcome.unwrap();
    let took = began.elapsed();
    assert!(took >= std::time::Duration::from_secs(11), "{took:?}");
    assert!(took < std::time::Duration::from_secs(14), "{took:?}");
    // The tab shows the cancelled read and still needs its rows; Refresh
    // rows reads them again on the same session.
    assert!(data.snapshot.needs_read && data.snapshot.rows.is_empty());
    let shown = data
        .snapshot
        .read_error
        .as_ref()
        .expect("the cancel is shown");
    assert_eq!(shown.message, "The read was cancelled.");
    let began = std::time::Instant::now();
    read(&mut data, &obj, Direction::Refresh).await.unwrap();
    let took = began.elapsed();
    assert!(took > std::time::Duration::from_secs(10), "{took:?}");
    assert!(!data.snapshot.needs_read);
    assert!(data.snapshot.read_error.is_none());
    assert_eq!(data.snapshot.rows.len(), 70);
}
