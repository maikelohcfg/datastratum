use datastratum_core::{
    MovementRowDisposition as Disposition, MovementWriteMode as Mode, Row, Value,
};
use datastratum_mysql::{Family, MovementWrite, MysqlConnection};
use std::{env, fs, path::Path};
use tokio::sync::mpsc;

async fn open() -> MysqlConnection {
    open_as("ds_profile_reader").await
}

/// The fixture account, or another account created with the same password.
async fn open_as(user: &str) -> MysqlConnection {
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
        user,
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

    // A full page of 272 columns cannot fit in one MySQL prepared statement.
    let full_page = (4..260)
        .map(|id| {
            let mut row = rows[0].clone();
            row[0] = Value::Int64(id.to_string());
            row[1] = Value::Int64((id + 1000).to_string());
            row[271] = Value::Int64((-id).to_string());
            row
        })
        .collect::<Vec<_>>();
    let (state, dispositions) = connection
        .movement_write(
            &table,
            &table.primary_key,
            &columns,
            &full_page,
            Mode::Append,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(state, MovementWrite::Committed));
    assert_eq!(dispositions, vec![Disposition::Inserted; 256]);
    assert_eq!(
        open()
            .await
            .movement_verify(&table, &columns, &full_page)
            .await
            .unwrap(),
        256
    );
}

#[tokio::test]
#[ignore = "requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
async fn integer_batches_keep_order_and_roll_back_unrelated_unique_conflicts() {
    const NAME: &str = "fixture_movement_batch_integer";
    ddl(&format!("DROP TABLE IF EXISTS {NAME}")).await;
    ddl(&format!(
        "CREATE TABLE {NAME} (tenant SMALLINT NOT NULL, id BIGINT UNSIGNED NOT NULL,
        serial INT NOT NULL UNIQUE, amount DECIMAL(38,6) NOT NULL, recorded DATETIME(6) NOT NULL,
        payload BLOB, PRIMARY KEY (tenant,id)) ENGINE=InnoDB"
    ))
    .await;
    let row = |ordinal: u32| -> Row {
        vec![
            Value::Int64((ordinal % 3).to_string()),
            Value::UInt64((u64::MAX - u64::from(ordinal)).to_string()),
            Value::Int64(ordinal.to_string()),
            Value::Decimal("9007199254740993.000321".into()),
            Value::Temporal("2026-12-09 10:11:12.654321".into()),
            if ordinal.is_multiple_of(5) {
                Value::Null
            } else {
                Value::Bytes(vec![ordinal as u8; 3000])
            },
        ]
    };
    let columns = ["tenant", "id", "serial", "amount", "recorded", "payload"].map(str::to_owned);
    let mut writer = open().await;
    let table = writer.movement_table(NAME).await.unwrap().unwrap();
    let keys = &table.primary_key;
    let mut initial = (0..130).step_by(2).map(row).collect::<Vec<_>>();
    for existing in &mut initial {
        existing[3] = Value::Decimal("-12345678901234567890.999900".into());
    }
    let (state, dispositions) = writer
        .movement_write(&table, keys, &columns, &initial, Mode::Append, || async {
            true
        })
        .await
        .unwrap();
    match state {
        MovementWrite::Committed => (),
        MovementWrite::Rejected(error) | MovementWrite::Unknown(error) => {
            panic!("Fixture append did not commit: {error:?}")
        }
    }
    assert_eq!(dispositions, vec![Disposition::Inserted; 65]);

    // A descending, interleaved request crosses both row-count and byte-count
    // statement boundaries. An existing key must skip any unrelated UNIQUE clash.
    let mut input = (0..130).rev().map(row).collect::<Vec<_>>();
    input.last_mut().unwrap()[2] = Value::Int64("2".into());
    let (state, dispositions) = writer
        .movement_write(
            &table,
            keys,
            &columns,
            &input,
            Mode::InsertMissing,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(state, MovementWrite::Committed));
    assert_eq!(
        dispositions,
        [Disposition::Inserted, Disposition::Skipped].repeat(65),
    );
    let expected = initial
        .into_iter()
        .chain((1..130).step_by(2).map(row))
        .collect::<Vec<_>>();
    let mut reader = open().await;
    assert_eq!(
        reader
            .movement_verify(&table, &columns, &expected)
            .await
            .unwrap(),
        130
    );
    let (state, repeated) = writer
        .movement_write(
            &table,
            keys,
            &columns,
            &input,
            Mode::InsertMissing,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(state, MovementWrite::Committed));
    assert_eq!(repeated, vec![Disposition::Skipped; 130]);
    assert_eq!(
        reader
            .movement_verify(&table, &columns, &expected)
            .await
            .unwrap(),
        130
    );

    // The unrelated conflict occurs after an earlier native insert statement.
    // Its rollback must cover that earlier statement as well as the final one.
    let mut conflict = (1000..1130).map(row).collect::<Vec<_>>();
    conflict.last_mut().unwrap()[2] = Value::Int64("0".into());
    let (state, dispositions) = writer
        .movement_write(
            &table,
            keys,
            &columns,
            &conflict,
            Mode::InsertMissing,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(state, MovementWrite::Rejected(error)
        if error.code == Some(1062) && error.sqlstate.as_deref() == Some("23000")));
    assert!(dispositions.is_empty());
    assert_eq!(
        reader
            .movement_verify_skipped(&table, keys, &columns, &conflict, Mode::UpdateOnly)
            .await
            .unwrap(),
        130,
    );
    assert_eq!(
        reader
            .movement_verify(&table, &columns, &expected)
            .await
            .unwrap(),
        130
    );

    let same_key = row(2000);
    let (state, dispositions) = writer
        .movement_write(
            &table,
            keys,
            &columns,
            &[same_key.clone(), same_key.clone()],
            Mode::InsertMissing,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(state, MovementWrite::Committed));
    assert_eq!(dispositions, [Disposition::Inserted, Disposition::Skipped]);
    assert_eq!(
        reader
            .movement_verify(&table, &columns, &[same_key])
            .await
            .unwrap(),
        1
    );

    let valid = row(2100);
    let mut missing_key = row(2101);
    missing_key[1] = Value::Null;
    let (state, dispositions) = writer
        .movement_write(
            &table,
            keys,
            &columns,
            &[valid.clone(), missing_key],
            Mode::Append,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(state, MovementWrite::Rejected(_)));
    assert!(dispositions.is_empty());
    assert_eq!(
        reader
            .movement_verify(&table, &columns, &[valid])
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
#[ignore = "requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
async fn native_text_batch_readback_preserves_collation_and_input_ordinals() {
    const NAME: &str = "fixture_movement_batch_text";
    ddl(&format!("DROP TABLE IF EXISTS {NAME}")).await;
    ddl(&format!(
        "CREATE TABLE {NAME}(tenant INT NOT NULL,
        code VARCHAR(32) CHARACTER SET utf8mb4 COLLATE utf8mb4_general_ci NOT NULL,
        payload VARCHAR(32) CHARACTER SET utf8mb4 NOT NULL, PRIMARY KEY (tenant,code)) ENGINE=InnoDB"
    ))
    .await;
    ddl(&format!(
        "INSERT INTO {NAME} VALUES (7,'Case','local'),(8,'PAD','old')"
    ))
    .await;
    let mut writer = open().await;
    let table = writer.movement_table(NAME).await.unwrap().unwrap();
    let cols = ["tenant", "code", "payload"].map(str::to_owned);
    let row = |tenant: i64, code: &str, payload: &str| -> Row {
        vec![
            Value::Int64(tenant.to_string()),
            Value::Text(code.into()),
            Value::Text(payload.into()),
        ]
    };
    let input = [
        row(8, "pad  ", "edited"),
        row(9, "missing", "later"),
        row(7, "case", "edited again"),
    ];
    let (state, changes) = writer
        .movement_write(
            &table,
            &table.primary_key,
            &cols,
            &input,
            Mode::UpdateOnly,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(state, MovementWrite::Committed));
    assert_eq!(
        changes,
        [
            Disposition::Updated,
            Disposition::Skipped,
            Disposition::Updated
        ]
    );
    let mut reader = open().await;
    assert_eq!(
        reader
            .movement_verify_keyed(&table, &table.primary_key, &cols, &input)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        reader.movement_verify(&table, &cols, &input).await.unwrap(),
        0
    );
    let keys = |rows: &[Row]| rows.iter().map(|row| row[..2].to_vec()).collect::<Vec<_>>();
    let requests = keys(&[
        input[0].clone(),
        input[1].clone(),
        input[2].clone(),
        row(8, "Pad", "irrelevant"),
    ]);
    let mut actual = Vec::new();
    reader
        .movement_observe(&table, &table.primary_key, &cols, &requests, |capture| {
            actual.push(capture)
        })
        .await
        .unwrap();
    let physical_pad = row(8, "PAD", "edited");
    assert_eq!(
        actual,
        [
            Some(physical_pad.clone()),
            None,
            Some(row(7, "Case", "edited again")),
            Some(physical_pad)
        ]
    );

    let (state, dispositions) = writer
        .movement_write(
            &table,
            &table.primary_key,
            &cols,
            &input,
            Mode::Upsert,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(state, MovementWrite::Committed));
    assert_eq!(
        dispositions,
        [
            Disposition::Updated,
            Disposition::Inserted,
            Disposition::Updated
        ]
    );
    assert_eq!(
        reader
            .movement_verify_keyed(&table, &table.primary_key, &cols, &input)
            .await
            .unwrap(),
        3
    );
}

#[tokio::test]
#[ignore = "requires a disposable verified TLS MariaDB 10.7+ fixture with database grants"]
async fn mariadb_native_uuid_and_bit_keys_batch_without_text_coercion() {
    if env::var("DS_TABLE_FAMILY").as_deref() != Ok("mariadb") {
        return;
    }
    const NAME: &str = "fixture_movement_batch_uuid";
    ddl(&format!("DROP TABLE IF EXISTS {NAME}")).await;
    ddl(&format!(
        "CREATE TABLE {NAME}(flag BIT(1) NOT NULL, token UUID NOT NULL, payload VARCHAR(32) NOT NULL,
        PRIMARY KEY (flag,token)) ENGINE=InnoDB"
    ))
    .await;
    const FIRST: &str = "aa000000-0000-4000-8000-000000000001";
    const SECOND: &str = "aa000000-0000-4000-8000-000000000002";
    ddl(&format!(
        "INSERT INTO {NAME} VALUES (b'1','{FIRST}','local')"
    ))
    .await;
    let mut writer = open().await;
    let table = writer.movement_table(NAME).await.unwrap().unwrap();
    let columns = ["flag", "token", "payload"].map(str::to_owned);
    let row = |flag, token: &str, payload: &str| -> Row {
        vec![
            Value::Bool(flag),
            Value::Uuid(token.into()),
            Value::Text(payload.into()),
        ]
    };
    let input = [
        row(true, SECOND, "second"),
        row(true, &FIRST.to_ascii_uppercase(), "keep"),
        row(false, FIRST, "flag differs"),
    ];
    let (state, dispositions) = writer
        .movement_write(
            &table,
            &table.primary_key,
            &columns,
            &input,
            Mode::InsertMissing,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(state, MovementWrite::Committed));
    assert_eq!(
        dispositions,
        [
            Disposition::Inserted,
            Disposition::Skipped,
            Disposition::Inserted
        ]
    );
    let expected = [
        input[0].clone(),
        row(true, FIRST, "local"),
        input[2].clone(),
    ];
    assert_eq!(
        open()
            .await
            .movement_verify(&table, &columns, &expected)
            .await
            .unwrap(),
        3
    );
}

#[tokio::test]
#[ignore = "requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
async fn foreign_keys_that_rewrite_other_tables_are_reported() {
    const TABLES: [&str; 4] = [
        "fixture_ref_cascade",
        "fixture_ref_cleared",
        "fixture_ref_kept",
        "fixture_ref_parent",
    ];
    for table in TABLES {
        ddl(&format!("DROP TABLE IF EXISTS {table}")).await;
    }
    ddl("CREATE TABLE fixture_ref_parent (id INT PRIMARY KEY, code VARCHAR(10) NOT NULL UNIQUE, note VARCHAR(20)) ENGINE=InnoDB").await;
    for (table, constraint, action) in [
        ("fixture_ref_cascade", "fixture_ref_follows", "CASCADE"),
        ("fixture_ref_cleared", "fixture_ref_clears", "SET NULL"),
        (
            "fixture_ref_kept",
            "fixture_ref_keeps",
            "RESTRICT ON DELETE CASCADE",
        ),
    ] {
        ddl(&format!(
            "CREATE TABLE {table} (id INT PRIMARY KEY, code VARCHAR(10), CONSTRAINT {constraint} \
             FOREIGN KEY (code) REFERENCES fixture_ref_parent (code) ON UPDATE {action}) ENGINE=InnoDB"
        ))
        .await;
    }
    let first = open()
        .await
        .movement_table("fixture_ref_parent")
        .await
        .unwrap()
        .unwrap();
    let references = first
        .update_references
        .iter()
        .map(|reference| {
            (
                reference.table.as_str(),
                reference.constraint.as_str(),
                reference.action.as_str(),
                reference.columns.clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        references,
        [
            (
                "fixture_ref_cascade",
                "fixture_ref_follows",
                "CASCADE",
                vec!["code".to_owned()]
            ),
            (
                "fixture_ref_cleared",
                "fixture_ref_clears",
                "SET NULL",
                vec!["code".to_owned()]
            ),
        ]
    );
    // Database grants cannot list foreign keys in tables of other databases,
    // so every indexed column may be referenced.
    assert_eq!(first.unlisted_reference_columns, ["code", "id"]);
    ddl("ALTER TABLE fixture_ref_cascade DROP FOREIGN KEY fixture_ref_follows").await;
    let second = open()
        .await
        .movement_table("fixture_ref_parent")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.update_references.len(), 1);
    assert_eq!(second.physical, first.physical);
    assert_ne!(second.revision, first.revision);
    for table in TABLES {
        ddl(&format!("DROP TABLE {table}")).await;
    }
}

#[tokio::test]
#[ignore = "requires a disposable verified TLS MySQL or MariaDB fixture with database grants, DS_TABLE_LIMITED_USER naming an account with the fixture password and SELECT, INSERT and UPDATE but not TRIGGER on the database, and permission for the fixture account to create triggers"]
async fn triggers_hidden_from_the_account_block_writes() {
    const NAME: &str = "fixture_hidden_trigger";
    ddl(&format!("DROP TABLE IF EXISTS {NAME}")).await;
    ddl(&format!("DROP TABLE IF EXISTS {NAME}_audit")).await;
    ddl(&format!(
        "CREATE TABLE {NAME} (id INT PRIMARY KEY, note VARCHAR(20)) ENGINE=InnoDB"
    ))
    .await;
    ddl(&format!(
        "CREATE TABLE {NAME}_audit (id INT PRIMARY KEY) ENGINE=InnoDB"
    ))
    .await;
    let visible = open().await.movement_table(NAME).await.unwrap().unwrap();
    assert!(visible.write_blocker.is_none());
    let user = env::var("DS_TABLE_LIMITED_USER").unwrap();
    let hidden = open_as(&user)
        .await
        .movement_table(NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        hidden.write_blocker,
        Some(datastratum_mysql::HIDDEN_TRIGGERS)
    );
    ddl(&format!(
        "CREATE TRIGGER {NAME}_insert AFTER INSERT ON {NAME} FOR EACH ROW INSERT INTO {NAME}_audit VALUES (NEW.id)"
    ))
    .await;
    // The trigger is invisible to this account, and its writes stay blocked.
    let mut limited = open_as(&user).await;
    let observed = limited.movement_table(NAME).await.unwrap().unwrap();
    assert_eq!(
        observed.write_blocker,
        Some(datastratum_mysql::HIDDEN_TRIGGERS)
    );
    assert!(
        limited
            .movement_append(
                &observed,
                &["id".to_owned(), "note".into()],
                &[vec![Value::Int64("1".into()), Value::Text("x".into())]],
                || async { true },
            )
            .await
            .is_err()
    );
    assert!(
        open()
            .await
            .movement_table(NAME)
            .await
            .unwrap()
            .unwrap()
            .write_blocker
            .is_some_and(|reason| reason.contains("has triggers"))
    );
    ddl(&format!("DROP TABLE {NAME}")).await;
    ddl(&format!("DROP TABLE {NAME}_audit")).await;
}
