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
    let password_path =
        env::var_os("DS_TABLE_PASSWORD_FILE").map_or_else(|| root.join("reader"), PathBuf::from);
    let password = fs::read_to_string(password_path).unwrap();
    MysqlConnection::connect_for_editor(
        family,
        "127.0.0.1",
        env::var("DS_TABLE_PORT").unwrap().parse().unwrap(),
        &env::var("DS_TABLE_DATABASE").unwrap_or_else(|_| "datastratum_fixture".into()),
        &env::var("DS_TABLE_USER").unwrap_or_else(|_| "ds_profile_reader".into()),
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

#[tokio::test]
#[ignore = "requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
async fn chunked_text_and_binary_keep_exact_values_and_duplicate_dispositions() {
    use datastratum_core::{
        MOVEMENT_BLOB_CHUNK_BYTES, MovementBlobKind, MovementRow, MovementRowDisposition,
        MovementSpool, MovementWriteMode,
    };
    let id = uuid::Uuid::new_v4().simple();
    let source = format!("movement_chunks_from_{id}");
    let target = format!("movement_chunks_to_{id}");
    for table in [&source, &target] {
        execute(&format!(
            "CREATE TABLE {table} (id INTEGER PRIMARY KEY, label LONGTEXT CHARACTER SET utf8mb4, payload LONGBLOB, accent LONGTEXT CHARACTER SET latin1) ENGINE=InnoDB"
        )).await;
    }
    execute(&format!(
        "INSERT INTO {source} VALUES
         (1, CONVERT(CONCAT(REPEAT(0xCEBBF09F93A65A,149796),0x656E6420) USING utf8mb4), REPEAT(0x00FF80A5,262144), REPEAT(_latin1 0xE9,524288)),
         (2, '', NULL, _latin1 0xE9), (3, NULL, X'', NULL)"
    )).await;
    let spool = MovementSpool::new(tempfile::tempfile().unwrap(), 4 * 1024 * 1024);
    let mut reader = open().await;
    let from = reader.movement_table(&source).await.unwrap().unwrap();
    let (sender, mut receiver) = mpsc::channel(1);
    let read = reader.movement_stream_chunked(&from, &spool, sender);
    let collect = async {
        let mut rows = Vec::new();
        while let Some(page) = receiver.recv().await {
            rows.extend(page);
        }
        rows
    };
    let (result, rows) = tokio::join!(read, collect);
    result.unwrap();
    assert_eq!(rows.len(), 3);
    let text = &rows[0].blobs[&1];
    let binary = &rows[0].blobs[&2];
    assert!(text.kind == MovementBlobKind::Text && binary.kind == MovementBlobKind::Bytes);
    assert_eq!(text.length, 1024 * 1024);
    assert_eq!(binary.length, text.length);
    let accent = &rows[0].blobs[&3];
    assert!(accent.kind == MovementBlobKind::Text);
    assert_eq!(accent.length, text.length);
    assert_eq!(accent.chars, 524288);
    assert_eq!(text.chars, 149796 * 3 + 4);
    assert_eq!(text.utf16_units, 149796 * 4 + 4);
    assert_eq!(
        rows[1].values[1..],
        [
            Value::Text(String::new()),
            Value::Null,
            Value::Text("é".into())
        ]
    );
    assert_eq!(
        rows[2].values[1..],
        [Value::Null, Value::Bytes(Vec::new()), Value::Null]
    );
    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
    for (index, offset) in (0..binary.length).step_by(buffer.len()).enumerate() {
        let length = spool.read(binary, offset, &mut buffer).unwrap();
        assert_eq!(length, MOVEMENT_BLOB_CHUNK_BYTES);
        assert!(
            buffer
                .chunks_exact(4)
                .all(|bytes| bytes == [0, 255, 128, 165]),
            "chunk {index}"
        );
    }

    let mut writer = open().await;
    let to = writer.movement_table(&target).await.unwrap().unwrap();
    let columns = [
        "id".into(),
        "label".into(),
        "payload".into(),
        "accent".into(),
    ];
    let key = &to.primary_key;
    let (result, dispositions) = writer
        .movement_write_chunked(
            &to,
            key,
            &columns,
            &rows,
            MovementWriteMode::Append,
            &spool,
            || async { true },
        )
        .await
        .unwrap();
    if let MovementWrite::Rejected(error) | MovementWrite::Unknown(error) = result {
        panic!("chunk write failed: {error} / {:?}", error.code);
    }
    assert_eq!(dispositions, [MovementRowDisposition::Inserted; 3]);
    assert_eq!(
        open()
            .await
            .movement_verify_chunked(&to, key, &columns, &rows, false, &spool)
            .await
            .unwrap(),
        3
    );
    execute(&format!(
        "UPDATE {target} SET payload=CONCAT(0x01,SUBSTRING(payload,2)) WHERE id=1"
    ))
    .await;
    let (result, dispositions) = writer
        .movement_write_chunked(
            &to,
            key,
            &columns,
            &rows,
            MovementWriteMode::InsertMissing,
            &spool,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(result, MovementWrite::Committed));
    assert_eq!(dispositions, [MovementRowDisposition::Skipped; 3]);
    assert_eq!(
        open()
            .await
            .movement_verify_chunked(&to, key, &columns, &rows, false, &spool)
            .await
            .unwrap(),
        2
    );

    let mut fingerprints = Vec::new();
    let keys = vec![vec![Value::Int64("1".into())]];
    open()
        .await
        .movement_observe_chunked(&to, key, &columns, &keys, |row, blobs| {
            assert!(row.is_some());
            fingerprints.push(blobs);
        })
        .await
        .unwrap();
    assert!(fingerprints[0][&1] == text.fingerprint());
    assert!(fingerprints[0][&2] != binary.fingerprint());

    let missing = MovementRow {
        values: vec![
            Value::Int64("4".into()),
            Value::Null,
            Value::Null,
            Value::Null,
        ],
        blobs: rows[0].blobs.clone(),
    };
    let (result, dispositions) = writer
        .movement_write_chunked(
            &to,
            key,
            &columns,
            &[rows[0].clone(), missing],
            MovementWriteMode::UpdateOnly,
            &spool,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(result, MovementWrite::Committed));
    assert_eq!(
        dispositions,
        [
            MovementRowDisposition::Updated,
            MovementRowDisposition::Skipped
        ]
    );
    assert_eq!(
        open()
            .await
            .movement_verify_chunked(&to, key, &columns, &rows, false, &spool)
            .await
            .unwrap(),
        3
    );

    let keyless = format!("movement_chunks_keyless_{id}");
    execute(&format!(
        "CREATE TABLE {keyless} (label LONGTEXT) ENGINE=InnoDB"
    ))
    .await;
    execute(&format!(
        "INSERT INTO {keyless} VALUES (REPEAT('x', 1048576))"
    ))
    .await;
    let table = reader.movement_table(&keyless).await.unwrap().unwrap();
    let (sender, mut receiver) = mpsc::channel(1);
    let error = reader
        .movement_stream_chunked(&table, &spool, sender)
        .await
        .unwrap_err();
    assert_eq!(
        error.movement_read_limit(),
        Some(&MovementReadLimit::KeylessCell {
            column: "label".into()
        })
    );
    assert!(receiver.recv().await.is_none());
    drop(reader);
    execute(&format!("DROP TABLE {source}, {target}, {keyless}")).await;
}
