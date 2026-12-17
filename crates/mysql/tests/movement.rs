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
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql or --engine mariadb; requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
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
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql or --engine mariadb; requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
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
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql or --engine mariadb; requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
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
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mariadb; requires a disposable verified TLS MariaDB 10.7+ fixture with database grants"]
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
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql or --engine mariadb; requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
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
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql or --engine mariadb; requires a disposable verified TLS MySQL or MariaDB fixture with database grants, DS_TABLE_LIMITED_USER naming an account with the fixture password and SELECT, INSERT and UPDATE but not TRIGGER on the database, and permission for the fixture account to create triggers"]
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

const TRIGGERS: Option<&str> =
    Some("The table has triggers or trigger metadata could not be checked.");

async fn partial_parent(account: &str, table: &str) -> datastratum_mysql::MovementTable {
    open_as(account)
        .await
        .movement_table(table)
        .await
        .unwrap()
        .unwrap()
}

/// Asserts that `account` sees the trigger and the hidden foreign key.
async fn sees_everything(account: &str) {
    let table = partial_parent(account, "partial_parent").await;
    assert_eq!(table.write_blocker, TRIGGERS, "{account}");
    assert!(table.unlisted_reference_columns.is_empty(), "{account}");
    assert_eq!(table.update_references.len(), 1, "{account}");
}

#[tokio::test]
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql; requires a disposable verified TLS MySQL 8.4 fixture with partial_revokes=ON and the ds_partial_* accounts and roles that script creates"]
async fn partial_revokes_do_not_prove_trigger_or_foreign_key_visibility() {
    if env::var("DS_TABLE_FAMILY").unwrap() != "mysql" {
        return;
    }
    // Without a revoke, global grants show the trigger and the key, held
    // directly, through an active role, or both. Members hold their write
    // privileges on the database directly, as the table definition needs.
    for account in [
        "ds_partial_none",
        "ds_partial_none_member",
        "ds_partial_none_mixed",
    ] {
        sees_everything(account).await;
    }
    // A revoke on the table's schema hides the trigger, held directly or
    // through the active role. The global TRIGGER grant proves nothing there.
    for account in ["ds_partial_trigger", "ds_partial_trigger_member"] {
        assert_eq!(
            partial_parent(account, "partial_parent")
                .await
                .write_blocker,
            Some(datastratum_mysql::HIDDEN_TRIGGERS),
            "{account}"
        );
    }
    // A revoke on another schema hides the referencing table there.
    for account in ["ds_partial_fk", "ds_partial_fk_member"] {
        let table = partial_parent(account, "partial_parent").await;
        assert!(table.update_references.is_empty(), "{account}");
        assert!(
            table
                .unlisted_reference_columns
                .contains(&"code".to_owned()),
            "{account}"
        );
    }
    // A role's revoke does not restrict the account's own global grant.
    // MySQL then shows no restriction, and the account sees everything.
    sees_everything("ds_partial_trigger_mixed").await;
    sees_everything("ds_partial_fk_mixed").await;
}

#[tokio::test]
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql or --engine mariadb; requires a disposable verified TLS MySQL or MariaDB fixture with the ds_process, ds_role_* and ds_column_name accounts that script creates"]
async fn active_roles_and_process_prove_metadata_visibility() {
    // Global privileges through a role count while the role is active. The
    // account holds its write privileges on the database directly, because
    // the table definition is proven complete only from direct grants.
    sees_everything("ds_role_member").await;
    let inactive = partial_parent("ds_role_inactive", "partial_parent").await;
    assert_eq!(
        inactive.write_blocker,
        Some(datastratum_mysql::HIDDEN_TRIGGERS)
    );
    assert!(inactive.update_references.is_empty());
    assert!(
        inactive
            .unlisted_reference_columns
            .contains(&"code".to_owned())
    );
    // A column grant on a column named like a privilege list proves no
    // table-wide TRIGGER, so the hidden trigger still blocks writes.
    assert_eq!(
        partial_parent("ds_column_name", "rv_t").await.write_blocker,
        Some(datastratum_mysql::HIDDEN_TRIGGERS)
    );
    // PROCESS reads every InnoDB foreign key, so database grants suffice.
    let process = partial_parent("ds_process", "partial_parent").await;
    assert!(process.unlisted_reference_columns.is_empty());
    let [reference] = process.update_references.as_slice() else {
        panic!("{:?}", process.update_references);
    };
    assert_eq!(
        (
            reference.schema.as_str(),
            reference.table.as_str(),
            reference.constraint.as_str(),
            reference.action.as_str(),
            reference.columns.as_slice()
        ),
        (
            "ds_hidden",
            "partial_child",
            "partial_follows",
            "CASCADE",
            ["code".to_owned()].as_slice()
        )
    );
    // InnoDB encodes other characters in its dictionary names.
    let odd = partial_parent("ds_process", "partial-parent$x").await;
    assert!(odd.unlisted_reference_columns.is_empty());
    let [reference] = odd.update_references.as_slice() else {
        panic!("{:?}", odd.update_references);
    };
    assert_eq!(
        (
            reference.schema.as_str(),
            reference.table.as_str(),
            reference.constraint.as_str(),
            reference.action.as_str()
        ),
        ("ds_hidden", "child-x", "odd-follows", "SET NULL")
    );
}

#[tokio::test]
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql or --engine mariadb; requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
async fn a_foreign_key_added_during_a_write_never_commits_unseen() {
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Mutex;
    const PARENT: &str = "fixture_late_parent";
    const CHILD: &str = "fixture_late_child";
    ddl(&format!("DROP TABLE IF EXISTS {CHILD}")).await;
    ddl(&format!("DROP TABLE IF EXISTS {PARENT}")).await;
    ddl(&format!(
        "CREATE TABLE {PARENT} (id INT PRIMARY KEY, code VARCHAR(10) NOT NULL UNIQUE) ENGINE=InnoDB"
    ))
    .await;
    ddl(&format!(
        "CREATE TABLE {CHILD} (id INT PRIMARY KEY, code VARCHAR(10)) ENGINE=InnoDB"
    ))
    .await;
    let mut seed = open().await;
    let table = seed.movement_table(PARENT).await.unwrap().unwrap();
    let columns = ["id".to_owned(), "code".into()];
    let row = |code: &str| -> Row { vec![Value::Int64("1".into()), Value::Text(code.into())] };
    let (seeded, _) = seed
        .movement_write(
            &table,
            &table.primary_key,
            &columns,
            &[row("x")],
            Mode::InsertMissing,
            || async { true },
        )
        .await
        .unwrap();
    assert!(matches!(seeded, MovementWrite::Committed));
    // While the Upsert holds its transaction open, another session adds a
    // cascading foreign key. Either the server makes it wait for the write,
    // or the write sees it before COMMIT and rolls back.
    let alter = Arc::new(Mutex::new(None::<tokio::task::JoinHandle<MovementWrite>>));
    let finished_during_write = Arc::new(Mutex::new(false));
    let (write, _) = open()
        .await
        .movement_write(
            &table,
            &table.primary_key,
            &columns,
            &[row("y")],
            Mode::Upsert,
            || {
                let alter = alter.clone();
                let finished = finished_during_write.clone();
                async move {
                    let mut alter = alter.lock().await;
                    if alter.is_none() {
                        let mut task = tokio::spawn(async {
                            open()
                                .await
                                .movement_ddl(&format!(
                                    "ALTER TABLE {CHILD} ADD CONSTRAINT fixture_late_follows \
                                     FOREIGN KEY (code) REFERENCES {PARENT} (code) ON UPDATE CASCADE"
                                ))
                                .await
                                .unwrap()
                        });
                        if let Ok(done) =
                            tokio::time::timeout(Duration::from_secs(3), &mut task).await
                        {
                            assert!(matches!(done.unwrap(), MovementWrite::Committed));
                            *finished.lock().await = true;
                            *alter = Some(tokio::spawn(async { MovementWrite::Committed }));
                        } else {
                            *alter = Some(task);
                        }
                    }
                    true
                }
            },
        )
        .await
        .unwrap();
    match &write {
        MovementWrite::Committed => println!("write committed"),
        MovementWrite::Rejected(error) | MovementWrite::Unknown(error) => {
            println!("write ended: {error:?}");
        }
    }
    let added = alter.lock().await.take().unwrap().await.unwrap();
    assert!(matches!(added, MovementWrite::Committed));
    if *finished_during_write.lock().await {
        println!("the foreign key was added during the write, which rolled back");
        assert!(matches!(write, MovementWrite::Rejected(_)));
    } else {
        // MySQL 8.4 holds the ALTER on the metadata lock. Describing the
        // table again before COMMIT then meets that lock, and the server
        // ends the write with a deadlock (1213) and rolls it back.
        println!("the server held the foreign key until the write ended");
        assert!(match &write {
            MovementWrite::Committed => true,
            MovementWrite::Rejected(error) => error.code == Some(1213),
            MovementWrite::Unknown(_) => false,
        });
    }
    ddl(&format!("DROP TABLE {CHILD}")).await;
    ddl(&format!("DROP TABLE {PARENT}")).await;
}

#[tokio::test]
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql or --engine mariadb; requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
async fn foreign_keys_to_generated_columns_name_the_generated_column() {
    ddl("DROP TABLE IF EXISTS fixture_generated_child").await;
    ddl("DROP TABLE IF EXISTS fixture_generated_parent").await;
    ddl("CREATE TABLE fixture_generated_parent (id INT PRIMARY KEY, a INT, b INT AS (a*2) STORED, UNIQUE (b)) ENGINE=InnoDB").await;
    let child = open()
        .await
        .movement_ddl(
            "CREATE TABLE fixture_generated_child (id INT PRIMARY KEY, b2 INT, CONSTRAINT fixture_generated_follows \
             FOREIGN KEY (b2) REFERENCES fixture_generated_parent (b) ON UPDATE CASCADE) ENGINE=InnoDB",
        )
        .await
        .unwrap();
    if let MovementWrite::Rejected(error) = &child {
        println!("the server refused a foreign key to a generated column: {error:?}");
    } else {
        // Where the server accepts it, an update of `a` cascades through `b`.
        // The review sees the generated column and blocks every assignment.
        assert!(matches!(child, MovementWrite::Committed));
        println!("the server accepted a foreign key to a generated column");
        let table = open()
            .await
            .movement_table("fixture_generated_parent")
            .await
            .unwrap()
            .unwrap();
        let [reference] = table.update_references.as_slice() else {
            panic!("{:?}", table.update_references);
        };
        assert_eq!(reference.columns, ["b"]);
        let generated = table
            .columns
            .iter()
            .map(|column| (column.name.as_str(), column.changes_itself))
            .collect::<Vec<_>>();
        assert_eq!(generated, [("id", false), ("a", false), ("b", true)]);
        ddl("DROP TABLE fixture_generated_child").await;
    }
    ddl("DROP TABLE fixture_generated_parent").await;
}

#[tokio::test]
#[ignore = "run python3 scripts/check-mysql-movement-native.py --engine mysql or --engine mariadb; requires a disposable verified TLS MySQL or MariaDB fixture with database grants"]
async fn on_update_timestamps_change_themselves_and_stay_writable() {
    for table in [
        "fixture_stamp_child",
        "fixture_stamp_parent",
        "fixture_stamp_alone",
    ] {
        ddl(&format!("DROP TABLE IF EXISTS {table}")).await;
    }
    // Both engines accept this shape, and updating `note` rewrites the child.
    ddl("CREATE TABLE fixture_stamp_parent (id INT PRIMARY KEY, note INT, \
         ts TIMESTAMP(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6), UNIQUE (ts)) ENGINE=InnoDB").await;
    ddl("CREATE TABLE fixture_stamp_child (id INT PRIMARY KEY, ts2 TIMESTAMP(6) NULL, CONSTRAINT fixture_stamp_follows \
         FOREIGN KEY (ts2) REFERENCES fixture_stamp_parent (ts) ON UPDATE CASCADE) ENGINE=InnoDB").await;
    ddl("CREATE TABLE fixture_stamp_alone (id INT PRIMARY KEY, note INT, \
         ts TIMESTAMP(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6)) ENGINE=InnoDB").await;
    let flags = |table: &datastratum_mysql::MovementTable| {
        table
            .columns
            .iter()
            .map(|column| (column.name.clone(), column.changes_itself, column.writable))
            .collect::<Vec<_>>()
    };
    let expected = vec![
        ("id".to_owned(), false, true),
        ("note".to_owned(), false, true),
        ("ts".to_owned(), true, true),
    ];
    let parent = open()
        .await
        .movement_table("fixture_stamp_parent")
        .await
        .unwrap()
        .unwrap();
    // The column changes itself but stays writable. The reference names it,
    // so the review blocks every assignment in Upsert and Update only.
    assert_eq!(flags(&parent), expected);
    let [reference] = parent.update_references.as_slice() else {
        panic!("{:?}", parent.update_references);
    };
    assert_eq!(reference.columns, ["ts"]);
    // Without a reference, an Upsert that maps the column still writes it.
    let mut writer = open().await;
    let alone = writer
        .movement_table("fixture_stamp_alone")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(flags(&alone), expected);
    assert!(alone.update_references.is_empty() && alone.write_blocker.is_none());
    let columns = ["id".to_owned(), "note".into(), "ts".into()];
    for note in ["1", "2"] {
        let (write, _) = writer
            .movement_write(
                &alone,
                &alone.primary_key,
                &columns,
                &[vec![
                    Value::Int64("1".into()),
                    Value::Int64(note.into()),
                    Value::Temporal("2026-12-17 08:09:10.123456".into()),
                ]],
                Mode::Upsert,
                || async { true },
            )
            .await
            .unwrap();
        assert!(matches!(write, MovementWrite::Committed), "{note}");
    }
    for table in [
        "fixture_stamp_child",
        "fixture_stamp_parent",
        "fixture_stamp_alone",
    ] {
        ddl(&format!("DROP TABLE {table}")).await;
    }
}
