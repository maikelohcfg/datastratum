use datastratum_core::Value;
use datastratum_mysql::{Family, MovementReadLimit, MovementWrite, MysqlConnection, TableFailure};
use std::{env, fs, path::PathBuf};
use tokio::sync::mpsc;

async fn open() -> MysqlConnection {
    let root = PathBuf::from(env::var_os("DS_TABLE_ROOT").unwrap());
    let family = if env::var("DS_TABLE_FAMILY").unwrap() == "mysql" {
        Family::Mysql
    } else {
        Family::Mariadb
    };
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let password = fs::read_to_string(root.join("reader")).unwrap();
    MysqlConnection::connect_for_editor(
        family,
        "127.0.0.1",
        env::var("DS_TABLE_PORT").unwrap().parse().unwrap(),
        "datastratum_fixture",
        "ds_profile_reader",
        password.trim_end().as_bytes(),
        Some(&ca),
    )
    .await
    .unwrap()
}

async fn execute(statement: &str) {
    assert!(matches!(
        open().await.movement_ddl(statement).await.unwrap(),
        MovementWrite::Committed
    ));
}

#[tokio::test]
#[ignore = "requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
async fn source_detects_oversized_cells_and_encoded_rows_separately() {
    let id = uuid::Uuid::new_v4().simple();
    let cells = format!("movement_limit_cells_{id}");
    let rows = format!("movement_limit_rows_{id}");
    execute(&format!(
        "CREATE TABLE {cells} (id INTEGER PRIMARY KEY, payload LONGTEXT) ENGINE=InnoDB"
    ))
    .await;
    execute(&format!(
        "INSERT INTO {cells} VALUES (1, REPEAT('x', 16384))"
    ))
    .await;
    let mut connection = open().await;
    let table = connection.movement_table(&cells).await.unwrap().unwrap();
    let (sender, mut pages) = mpsc::channel(1);
    connection.movement_stream(&table, sender).await.unwrap();
    let page = pages.recv().await.unwrap();
    assert!(matches!(&page[0][1], Value::Text(value) if value.len() == 16 * 1024));
    execute(&format!(
        "UPDATE {cells} SET payload=CONCAT('private fixture sample', REPEAT('x', 16384))"
    ))
    .await;
    let (sender, mut pages) = mpsc::channel(1);
    let error = connection
        .movement_stream(&table, sender)
        .await
        .unwrap_err();
    assert_eq!(error.kind, TableFailure::Limit);
    assert_eq!(
        error.movement_read_limit(),
        Some(&MovementReadLimit::Cell {
            column: "payload".into(),
            bytes: 16 * 1024
        })
    );
    assert!(!error.to_string().contains("private fixture sample"));
    assert!(pages.recv().await.is_none());
    drop(connection);

    let columns = (0..70)
        .map(|index| format!("payload_{index} LONGTEXT"))
        .collect::<Vec<_>>()
        .join(", ");
    execute(&format!(
        "CREATE TABLE {rows} (id INTEGER PRIMARY KEY, {columns}) ENGINE=InnoDB"
    ))
    .await;
    let values = vec!["REPEAT('x', 16384)"; 70].join(", ");
    execute(&format!("INSERT INTO {rows} VALUES (1, {values})")).await;
    let mut connection = open().await;
    let table = connection.movement_table(&rows).await.unwrap().unwrap();
    let (sender, mut pages) = mpsc::channel(1);
    let error = connection
        .movement_stream(&table, sender)
        .await
        .unwrap_err();
    assert_eq!(
        error.movement_read_limit(),
        Some(&MovementReadLimit::Row { bytes: 1024 * 1024 })
    );
    assert!(pages.recv().await.is_none());
    drop(connection);
    execute(&format!("DROP TABLE {cells}, {rows}")).await;
}
