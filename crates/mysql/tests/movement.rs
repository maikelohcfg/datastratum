use datastratum_core::{MovementRowDisposition as Disposition, MovementWriteMode as Mode, Value};
use datastratum_mysql::{Family, MovementWrite, MysqlConnection};
use std::{env, fs, path::Path};
use tokio::sync::mpsc;

async fn open() -> MysqlConnection {
    let directory = env::var("DS_TABLE_ROOT").unwrap();
    let root = Path::new(&directory);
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

async fn ddl(statement: &str) {
    assert!(matches!(
        open().await.movement_ddl(statement).await.unwrap(),
        MovementWrite::Committed
    ));
}

#[tokio::test]
#[ignore = "requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
async fn wide_source_and_destination_preserve_keyed_write_boundaries() {
    let source = "fixture_movement_wide_from";
    let target = "fixture_movement_wide_to";
    let fields = (0..270)
        .map(|index| format!("f{index} INTEGER NULL"))
        .collect::<Vec<_>>()
        .join(", ");
    for table in [source, target] {
        ddl(&format!("DROP TABLE IF EXISTS {table}")).await;
        ddl(&format!(
            "CREATE TABLE {table} (id INTEGER PRIMARY KEY, code INTEGER NOT NULL UNIQUE, {fields}) ENGINE=InnoDB"
        )).await;
    }
    ddl(&format!(
        "INSERT INTO {source} (id, code, f269) VALUES (1, 10, 90), (2, 20, 80)"
    ))
    .await;
    let mut connection = open().await;
    let source = connection.movement_table(source).await.unwrap().unwrap();
    assert_eq!(source.columns.len(), 272);
    assert!(!source.columns[271].defaulted);
    let (output, mut input) = mpsc::channel(1);
    connection.movement_stream(&source, output).await.unwrap();
    let mut rows = input.recv().await.unwrap();
    rows.sort_by_key(|row| match &row[0] {
        Value::Int64(key) => key.parse::<i64>().unwrap(),
        _ => panic!("Expected an integer fixture key"),
    });
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][271], Value::Int64("90".into()));
    let table = connection.movement_table(target).await.unwrap().unwrap();
    let columns = table
        .columns
        .iter()
        .map(|column| column.name.clone())
        .collect::<Vec<_>>();
    assert_eq!(columns.len(), 272);
    assert!(table.write_blocker.is_none());

    let (result, dispositions) = connection
        .movement_write(
            &table,
            &table.primary_key,
            &columns,
            &rows,
            Mode::InsertMissing,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(result, MovementWrite::Committed));
    assert_eq!(dispositions, [Disposition::Inserted, Disposition::Inserted]);
    assert_eq!(
        open()
            .await
            .movement_verify(&table, &columns, &rows)
            .await
            .unwrap(),
        2
    );

    let (result, dispositions) = connection
        .movement_write(
            &table,
            &table.primary_key,
            &columns,
            &rows,
            Mode::InsertMissing,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(result, MovementWrite::Committed));
    assert_eq!(dispositions, [Disposition::Skipped, Disposition::Skipped]);
    assert_eq!(
        open()
            .await
            .movement_verify_skipped(
                &table,
                &table.primary_key,
                &columns,
                &rows,
                Mode::InsertMissing
            )
            .await
            .unwrap(),
        2
    );

    let mut update = rows[0].clone();
    update[271] = Value::Int64("33".into());
    let mut missing = update.clone();
    missing[0] = Value::Int64("3".into());
    missing[1] = Value::Int64("30".into());
    let (result, dispositions) = connection
        .movement_write(
            &table,
            &table.primary_key,
            &columns,
            &[update.clone(), missing.clone()],
            Mode::UpdateOnly,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(result, MovementWrite::Committed));
    assert_eq!(dispositions, [Disposition::Updated, Disposition::Skipped]);
    assert_eq!(
        open()
            .await
            .movement_verify(&table, &columns, &[update.clone(), missing.clone()])
            .await
            .unwrap(),
        1
    );
    let mut observed = Vec::new();
    open()
        .await
        .movement_observe(
            &table,
            &["code".into()],
            &columns,
            &[vec![update[1].clone()], vec![missing[1].clone()]],
            |row| observed.push(row),
        )
        .await
        .unwrap();
    assert_eq!(observed, [Some(update.clone()), None]);

    let mut conflict = rows[1].clone();
    conflict[1] = Value::Int64("10".into());
    let (result, _) = connection
        .movement_write(
            &table,
            &table.primary_key,
            &columns,
            &[missing.clone(), conflict],
            Mode::Upsert,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(result, MovementWrite::Rejected(error) if error.code == Some(1062)));
    assert_eq!(
        open()
            .await
            .movement_verify_skipped(
                &table,
                &table.primary_key,
                &columns,
                std::slice::from_ref(&missing),
                Mode::UpdateOnly
            )
            .await
            .unwrap(),
        1
    );
    let (result, dispositions) = connection
        .movement_write(
            &table,
            &table.primary_key,
            &columns,
            &[update, missing],
            Mode::Upsert,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(result, MovementWrite::Committed));
    assert_eq!(dispositions, [Disposition::Updated, Disposition::Inserted]);

    let match_columns = vec!["code".to_owned()];
    assert_eq!(
        table.unique_keys.as_slice(),
        std::slice::from_ref(&match_columns)
    );
    let update_columns = vec!["code".to_owned(), "f269".to_owned()];
    let updates = vec![vec![Value::Int64("10".into()), Value::Int64("44".into())]];
    let (result, dispositions) = connection
        .movement_write(
            &table,
            &match_columns,
            &update_columns,
            &updates,
            Mode::UpdateOnly,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(result, MovementWrite::Committed));
    assert_eq!(dispositions, [Disposition::Updated]);
    assert_eq!(
        open()
            .await
            .movement_verify_keyed(&table, &match_columns, &update_columns, &updates)
            .await
            .unwrap(),
        1
    );
}
