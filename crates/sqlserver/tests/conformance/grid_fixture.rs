use super::{fixture, read_fixture, run};
use datastratum_core::{
    FilterOperator, MovementRowDisposition as Disposition, MovementWriteMode as Mode,
    TableApplyState, TableEditRequest, TableFieldEdit, TableFilter, TableQuery, TableSort, Value,
};
use datastratum_sqlserver::{Session, grid::GridPlan};
use std::collections::HashMap;
use tokio::sync::mpsc;

#[tokio::test]
#[ignore = "requires the project-owned TLS SQL Server fixture"]
async fn sqlserver_transfer_counts_binary_pages_by_decoded_bytes() {
    let mut writer = Session::connect(fixture()).await.unwrap();
    let name = format!("movement_binary_page_{}", writer.identity().spid);
    run(
        &mut writer,
        &format!(
            "CREATE TABLE dbo.{name} (id BIGINT PRIMARY KEY, payload VARBINARY(4096) NOT NULL)"
        ),
    )
    .await;
    let object = writer
        .objects_matching(0, 1, &name, Some("dbo"), true)
        .await
        .unwrap()
        .items
        .remove(0);
    let table = writer.grid_table(object.id).await.unwrap();
    let columns = ["id".into(), "payload".into()];
    let rows = (1..=253)
        .map(|id: u16| {
            let mut bytes = vec![b'q'; 4096];
            bytes[..2].copy_from_slice(&id.to_be_bytes());
            vec![Value::Int64(id.to_string()), Value::Bytes(bytes)]
        })
        .collect::<Vec<_>>();
    let plan = GridPlan::movement_keyed(&table, &columns, &rows, Mode::InsertMissing).unwrap();
    let (applied, dispositions) = writer.grid_apply_keyed(&plan).await;
    assert_eq!(
        applied.state,
        TableApplyState::Committed,
        "{:?}",
        applied.error
    );
    assert_eq!(dispositions, [Disposition::Inserted; 253]);
    let mut reader = Session::connect(fixture()).await.unwrap();
    assert_eq!(
        reader
            .movement_verify(&table, &columns, &rows)
            .await
            .unwrap(),
        253
    );
    let browse = reader
        .grid_page(
            &table,
            &TableQuery {
                limit: 250,
                ..TableQuery::default()
            },
            None,
        )
        .await
        .unwrap();
    run(&mut writer, &format!("DROP TABLE dbo.{name}")).await;
    assert!(browse.next.is_some() && browse.rows.len() < 250);
    assert!(serde_json::to_vec(&browse.rows).unwrap().len() <= 2 * 1024 * 1024);
}

#[tokio::test]
#[ignore = "requires the project-owned TLS SQL Server fixture"]
async fn sqlserver_transfer_uses_native_text_and_uuid_key_equality() {
    let mut setup = Session::connect(fixture()).await.unwrap();
    let first_uuid = "aa000000-0000-4000-8000-000000000001";
    let second_uuid = "aa000000-0000-4000-8000-000000000002";
    for (suffix, collation, case_disposition) in [
        ("binary", "Latin1_General_100_BIN2", Disposition::Inserted),
        ("folded", "Latin1_General_100_CI_AS", Disposition::Skipped),
    ] {
        let name = format!("movement_text_{}_{}", setup.identity().spid, suffix);
        run(&mut setup, &format!(
            "CREATE TABLE dbo.{name} (token uniqueidentifier NOT NULL, code nvarchar(32) COLLATE {collation} NOT NULL,
             payload nvarchar(32) NOT NULL, PRIMARY KEY (token,code));
             INSERT INTO dbo.{name} VALUES ('{first_uuid}',N'Case',N'local case'),('{first_uuid}',N'Pad',N'local pad');"
        )).await;
        let mut writer = Session::connect(fixture()).await.unwrap();
        let object = writer
            .objects_matching(0, 10, &name, Some("dbo"), true)
            .await
            .unwrap()
            .items
            .remove(0);
        let table = writer.grid_table(object.id).await.unwrap();
        let row = |token: &str, code: &str, payload: &str| {
            vec![
                Value::Uuid(token.into()),
                Value::Text(code.into()),
                Value::Text(payload.into()),
            ]
        };
        let rows = [
            row(first_uuid, "case", "source case"),
            row(first_uuid, "Pad ", "source pad"),
            row(second_uuid, "Case", "other uuid"),
        ];
        let (send, keys) = mpsc::channel(2);
        send.send(rows.iter().map(|row| row[..2].to_vec()).collect())
            .await
            .unwrap();
        drop(send);
        writer.movement_check_text_keys(&table, keys).await.unwrap();
        let columns = ["token".into(), "code".into(), "payload".into()];
        let plan = GridPlan::movement_keyed(&table, &columns, &rows, Mode::InsertMissing).unwrap();
        let (first, effects) = writer.grid_apply_keyed(&plan).await;
        assert_eq!(first.state, TableApplyState::Committed, "{:?}", first.error);
        assert_eq!(
            effects,
            [
                case_disposition,
                Disposition::Skipped,
                Disposition::Inserted
            ]
        );
        let (second, effects) = writer.grid_apply_keyed(&plan).await;
        assert_eq!(
            second.state,
            TableApplyState::Committed,
            "{:?}",
            second.error
        );
        assert_eq!(effects, [Disposition::Skipped; 3]);

        let mut check = Session::connect(fixture()).await.unwrap();
        let (send, keys) = mpsc::channel(2);
        send.send(vec![row(first_uuid, "Pad", "first")[..2].to_vec()])
            .await
            .unwrap();
        send.send(vec![row(first_uuid, "Pad ", "second")[..2].to_vec()])
            .await
            .unwrap();
        drop(send);
        let duplicate = check
            .movement_check_text_keys(&table, keys)
            .await
            .unwrap_err();
        assert!(
            matches!(duplicate.number, Some(2601 | 2627)),
            "{duplicate:?}"
        );

        let values = run(
            &mut setup,
            &format!("SELECT payload FROM dbo.{name} ORDER BY payload;"),
        )
        .await;
        let mut expected = vec!["local case", "local pad", "other uuid"];
        if case_disposition == Disposition::Inserted {
            expected.push("source case");
        }
        assert_eq!(
            values.sets[0].rows,
            expected
                .into_iter()
                .map(|text| vec![Value::Text(text.into())])
                .collect::<Vec<_>>()
        );
        run(&mut setup, &format!("DROP TABLE dbo.{name};")).await;
    }
}

#[tokio::test]
#[ignore = "requires the project-owned TLS SQL Server fixture"]
async fn sqlserver_transfer_applies_only_the_reviewed_primary_key_mode() {
    let mut setup = Session::connect(fixture()).await.unwrap();
    let mut writer = Session::connect(fixture()).await.unwrap();
    let name = format!("movement_modes_{}", setup.identity().spid);
    run(
        &mut setup,
        &format!(
        "CREATE TABLE dbo.{name} (id INT NOT NULL, category INT NOT NULL, code INT NOT NULL UNIQUE,
         PRIMARY KEY (id, category)); INSERT INTO dbo.{name} VALUES (1, 1, 100);"
    ),
    )
    .await;
    let object = writer
        .objects_matching(0, 10, &name, Some("dbo"), true)
        .await
        .unwrap()
        .items
        .remove(0);
    let table = writer.grid_table(object.id).await.unwrap();
    let columns = ["id".into(), "category".into(), "code".into()];
    let values = |id: i32, code: i32| {
        [id, 1, code]
            .into_iter()
            .map(|value| Value::Int64(value.to_string()))
            .collect::<Vec<_>>()
    };
    let rows = [values(1, 200), values(2, 300)];

    let plan = GridPlan::movement_keyed(&table, &columns, &rows, Mode::UpdateOnly).unwrap();
    let (result, dispositions) = writer.grid_apply_keyed(&plan).await;
    assert_eq!(
        result.state,
        TableApplyState::Committed,
        "{:?}",
        result.error
    );
    assert_eq!(dispositions, [Disposition::Updated, Disposition::Skipped]);
    let mut reader = Session::connect(fixture()).await.unwrap();
    assert_eq!(
        reader
            .movement_verify(&table, &columns, &rows[..1])
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        reader
            .movement_verify_skipped(&table, &columns, &rows[1..], Mode::UpdateOnly)
            .await
            .unwrap(),
        1
    );

    let plan = GridPlan::movement_keyed(&table, &columns, &rows, Mode::InsertMissing).unwrap();
    let (result, dispositions) = writer.grid_apply_keyed(&plan).await;
    assert_eq!(
        result.state,
        TableApplyState::Committed,
        "{:?}",
        result.error
    );
    assert_eq!(dispositions, [Disposition::Skipped, Disposition::Inserted]);
    let (_, dispositions) = writer.grid_apply_keyed(&plan).await;
    assert_eq!(dispositions, [Disposition::Skipped, Disposition::Skipped]);

    let conflicting = [values(1, 400), values(3, 300)];
    let plan = GridPlan::movement_keyed(&table, &columns, &conflicting, Mode::Upsert).unwrap();
    let (result, _) = writer.grid_apply_keyed(&plan).await;
    assert_eq!(
        result.state,
        TableApplyState::RolledBack,
        "{:?}",
        result.error
    );
    assert_eq!(
        reader
            .movement_verify(&table, &columns, &rows)
            .await
            .unwrap(),
        2
    );
    run(&mut setup, &format!("DROP TABLE dbo.{name};")).await;
}

#[tokio::test]
#[ignore = "requires the project-owned TLS SQL Server fixture"]
async fn sqlserver_wide_grid_selects_late_columns_and_keeps_row_keys() {
    let mut editor = Session::connect(fixture()).await.unwrap();
    let mut grid = Session::connect(fixture()).await.unwrap();
    let name = format!("wide_grid_{}", editor.identity().spid);
    let fields = (1..=256)
        .map(|i| format!("c{i} INT"))
        .collect::<Vec<_>>()
        .join(", ");
    run(
        &mut editor,
        &format!(
            "CREATE TABLE dbo.{name} ({fields}, id BIGINT PRIMARY KEY);
         INSERT INTO dbo.{name}(c256,id) VALUES(18,9007199254740993),(19,9007199254740994);"
        ),
    )
    .await;
    let object = grid
        .objects_matching(0, 10, &name, Some("dbo"), true)
        .await
        .unwrap()
        .items
        .remove(0);
    let table = grid.grid_table(object.id).await.unwrap();
    let info = table.info(
        "grid".into(),
        "editor".into(),
        grid.identity().database_user.clone(),
    );
    assert_eq!(table.column_options().len(), 257);
    assert_eq!(info.columns.len(), 256);
    assert_eq!(info.key_columns, [257]);
    assert!(!info.can_update && !info.can_insert && !info.can_delete);
    let query = TableQuery {
        limit: 1,
        ..Default::default()
    };
    let first = grid.grid_page(&table, &query, None).await.unwrap();
    assert_eq!(first.rows[0][255], Value::Int64("9007199254740993".into()));
    assert!(first.next.is_some());

    let selected = grid
        .grid_table_projected(object.id, Some(&["c256".into()]))
        .await
        .unwrap();
    assert!(selected.same_catalog(&table));
    let first = grid.grid_page(&selected, &query, None).await.unwrap();
    assert_eq!(
        first.rows[0],
        [
            Value::Int64("18".into()),
            Value::Int64("9007199254740993".into())
        ]
    );
    let second = grid
        .grid_page(&selected, &query, first.next.as_ref())
        .await
        .unwrap();
    assert_eq!(
        second.rows[0],
        [
            Value::Int64("19".into()),
            Value::Int64("9007199254740994".into())
        ]
    );
    assert!(second.next.is_none());
    run(&mut editor, &format!("DROP TABLE dbo.{name};")).await;
}

#[tokio::test]
#[ignore = "requires the project-owned TLS SQL Server fixture"]
async fn sqlserver_grid_reads_typed_keys_and_applies_one_reviewed_transaction() {
    let mut editor = Session::connect(fixture()).await.unwrap();
    let mut grid = Session::connect(fixture()).await.unwrap();
    assert_ne!(editor.identity().spid, grid.identity().spid);
    let name = format!("grid ] native {}", editor.identity().spid);
    let address = format!("dbo.[{}]", name.replace(']', "]]"));
    run(&mut editor, &format!("CREATE TABLE {address} (
        serial bigint IDENTITY(9007199254740993,1) NOT NULL,
        group_id smallint NOT NULL,
        amount decimal(38,4) NULL CHECK (amount >= 0),
        note nvarchar(80) NOT NULL DEFAULT N'λ',
        exact_time datetimeoffset(7) NULL,
        rv rowversion NOT NULL,
        calculated AS group_id * 2,
        costs money NULL,
        PRIMARY KEY (group_id,serial));
        INSERT INTO {address} (group_id,amount,costs) VALUES (2,10,0.0001), (2,10,NULL), (1,NULL,NULL), (3,20,NULL);
    ")).await;
    let object = grid
        .objects_matching(0, 10, &name, Some("dbo"), true)
        .await
        .unwrap()
        .items
        .remove(0);
    let table = grid.grid_table(object.id).await.unwrap();
    let info = table.info(
        "grid".into(),
        "editor".into(),
        grid.identity().database_user.clone(),
    );
    assert_eq!(info.key_columns, vec![2, 1]);
    assert!(info.can_insert && info.can_update && info.can_delete);
    assert!(info.columns[0].identity && !info.columns[0].insertable);
    assert!(info.columns[5].generated && !info.columns[5].updatable);
    assert!(info.columns[6].generated && !info.columns[6].updatable);
    let query = TableQuery {
        filters: vec![],
        order: vec![TableSort {
            column: 3,
            descending: false,
            nulls_first: false,
        }],
        limit: 2,
    };
    let first = grid.grid_page(&table, &query, None).await.unwrap();
    assert_eq!(first.rows[0][0], Value::Int64("9007199254740993".into()));
    assert_eq!(first.rows[1][0], Value::Int64("9007199254740994".into()));
    assert_eq!(first.rows[0][7], Value::Decimal("0.0001".into()));
    assert!(matches!(&first.rows[0][5], Value::Bytes(bytes) if bytes.len() == 8));
    let second = grid
        .grid_page(&table, &query, first.next.as_ref())
        .await
        .unwrap();
    assert_eq!(second.rows[0][2], Value::Decimal("20.0000".into()));
    assert_eq!(second.rows[1][2], Value::Null);
    assert!(second.next.is_none());

    let exact = |column, value: &str| TableFieldEdit {
        column,
        value: Some(value.into()),
    };
    let mut captured = HashMap::from([
        ("a".into(), first.rows[0].clone()),
        ("b".into(), first.rows[1].clone()),
    ]);
    for invalid in [
        exact(1, "3"),
        exact(6, "0x00"),
        exact(7, "10"),
        exact(3, "1.00001"),
    ] {
        assert!(
            GridPlan::new(
                &table,
                &captured,
                &[TableEditRequest::Update {
                    row_id: "a".into(),
                    fields: vec![invalid]
                }]
            )
            .is_err()
        );
    }
    let update = TableEditRequest::Update {
        row_id: "a".into(),
        fields: vec![
            exact(3, "9007199254740993.0100"),
            exact(5, "2020-03-01T00:02:03.1234567+05:30"),
        ],
    };
    let insert = TableEditRequest::Insert {
        change_id: "new".into(),
        fields: vec![
            exact(2, "5"),
            exact(3, "1234567890123456789012345678901234.5555"),
        ],
        default_values: false,
    };
    let plan = GridPlan::new(
        &table,
        &captured,
        &[
            update,
            TableEditRequest::Delete { row_id: "b".into() },
            insert,
        ],
    )
    .unwrap();
    assert_eq!(plan.statements().len(), 3);
    assert!(!plan.statements()[0].sql.contains("9007199254740993"));
    let receipt = grid.grid_apply(&plan).await;
    assert_eq!(
        receipt.state,
        TableApplyState::Committed,
        "{:?}",
        receipt.error
    );
    assert_eq!(receipt.affected_rows, 3);
    let result = grid
        .grid_page(
            &table,
            &TableQuery {
                filters: vec![TableFilter {
                    column: 3,
                    operator: FilterOperator::Ge,
                    value: Some(Value::Decimal("9007199254740993.0100".into())),
                }],
                ..TableQuery::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.rows.len(), 2);
    assert_ne!(result.rows[0][5], first.rows[0][5]);
    assert_eq!(
        result.rows[0][2],
        Value::Decimal("9007199254740993.0100".into())
    );
    assert_eq!(
        result.rows[0][4],
        Value::Temporal("2020-03-01T00:02:03.1234567+05:30".into())
    );
    assert_eq!(result.rows[1][0], Value::Int64("9007199254740997".into()));
    assert_eq!(result.rows[1][3], Value::Text("λ".into()));
    assert_eq!(result.rows[1][6], Value::Int64("10".into()));

    let stale = GridPlan::new(
        &table,
        &captured,
        &[TableEditRequest::Delete { row_id: "a".into() }],
    )
    .unwrap();
    assert_eq!(
        grid.grid_apply(&stale).await.state,
        TableApplyState::Conflict
    );
    captured.insert("a".into(), result.rows[0].clone());
    let violation = GridPlan::new(
        &table,
        &captured,
        &[
            TableEditRequest::Update {
                row_id: "a".into(),
                fields: vec![exact(4, "roll me back")],
            },
            TableEditRequest::Insert {
                change_id: "fail".into(),
                fields: vec![exact(2, "6"), exact(3, "-1")],
                default_values: false,
            },
        ],
    )
    .unwrap();
    let receipt = grid.grid_apply(&violation).await;
    assert_eq!(receipt.state, TableApplyState::RolledBack);
    assert_eq!(receipt.error.unwrap().number, Some(547));
    let after = grid
        .grid_page(&table, &TableQuery::default(), None)
        .await
        .unwrap();
    assert_eq!(after.rows.len(), 4);
    assert_eq!(after.rows[1][3], Value::Text("λ".into()));

    let keyless = format!("grid_keyless_{}", editor.identity().spid);
    run(
        &mut editor,
        &format!(
            "CREATE TABLE dbo.[{keyless}] (data int); INSERT INTO dbo.[{keyless}] VALUES (1),(2),(2),(3),(NULL); "
        ),
    )
    .await;
    let object = grid
        .objects_matching(0, 2, &keyless, Some("dbo"), true)
        .await
        .unwrap()
        .items
        .remove(0);
    let keyless_table = grid.grid_table(object.id).await.unwrap();
    let info = keyless_table.info("grid".into(), "editor".into(), "role".into());
    let query = TableQuery {
        filters: vec![TableFilter {
            column: info.columns[0].number,
            operator: FilterOperator::Ge,
            value: Some(Value::Int64("2".into())),
        }],
        order: vec![TableSort {
            column: info.columns[0].number,
            descending: true,
            nulls_first: false,
        }],
        limit: 2,
    };
    let first = grid.grid_page(&keyless_table, &query, None).await.unwrap();
    assert_eq!(
        first.rows,
        [
            vec![Value::Int64("3".into())],
            vec![Value::Int64("2".into())]
        ]
    );
    assert!(!first.limited && first.next.is_some());
    let second = grid
        .grid_page(&keyless_table, &query, first.next.as_ref())
        .await
        .unwrap();
    assert_eq!(second.rows, [first.rows[1].clone()]);
    assert!(second.next.is_none());
    assert!(
        grid.grid_page(&keyless_table, &TableQuery::default(), first.next.as_ref())
            .await
            .is_err()
    );
    assert!(!info.can_insert && !info.can_update && !info.can_delete);
    assert!(
        info.read_only_reason
            .as_deref()
            .unwrap()
            .contains("no declared primary key")
    );
    let captured = HashMap::from([("keyless".into(), first.rows[0].clone())]);
    for change in [
        TableEditRequest::Delete {
            row_id: "keyless".into(),
        },
        TableEditRequest::Update {
            row_id: "keyless".into(),
            fields: vec![],
        },
        TableEditRequest::Insert {
            change_id: "keyless-insert".into(),
            default_values: true,
            fields: vec![],
        },
    ] {
        assert!(GridPlan::new(&keyless_table, &captured, &[change]).is_err());
    }
    run(
        &mut editor,
        &format!("DROP TABLE dbo.[{keyless}],{address};"),
    )
    .await;
}

#[tokio::test]
#[ignore = "requires the project-owned TLS SQL Server fixture"]
async fn sqlserver_movement_copies_typed_batches_and_verifies_schema() {
    use datastratum_core::DiagramObjectRef;
    use datastratum_sqlserver::grid::{MovementCommit, MovementReadError};
    use tokio::sync::mpsc;

    let mut source = Session::connect(fixture()).await.unwrap();
    let mut destination = Session::connect(fixture()).await.unwrap();
    let prefix = format!("movement_{}", source.identity().spid);
    let from = format!("{prefix}_source");
    let to = format!("{prefix}_target");
    let absent = format!("{prefix}_rollback");
    let wide = format!("{prefix}_wide");
    let shape = "(id bigint PRIMARY KEY, amount decimal(38,4) NOT NULL, label nvarchar(30), observed datetimeoffset(7))";
    let create = format!("CREATE TABLE dbo.{from} {shape}; INSERT INTO dbo.{from}
        SELECT TOP (105) 9007199254740992 + ROW_NUMBER() OVER(ORDER BY object_id), -9007199254740993.0100,
            N'Movement λ', CONVERT(datetimeoffset(7),'2020-03-01T00:02:03.1234567+05:30')
        FROM sys.all_objects ORDER BY object_id;");
    run(&mut source, &create).await;

    assert_eq!(
        source.movement_database().await.unwrap(),
        destination.movement_database().await.unwrap()
    );
    assert_ne!(source.identity().spid, destination.identity().spid);
    let listing = source.movement_objects(None).await.unwrap();
    assert!(
        listing
            .objects
            .contains(&DiagramObjectRef::new("dbo", &from))
    );
    let source_meta = source
        .objects_matching(0, 10, &from, Some("dbo"), true)
        .await
        .unwrap()
        .items
        .remove(0);
    let source_table = source.grid_table(source_meta.id).await.unwrap();
    let (sender, mut receiver) = mpsc::channel(1);
    let stream = tokio::spawn(async move {
        source
            .movement_stream(&source_table, sender, 1024 * 1024)
            .await
    });
    let mut batches = Vec::new();
    while let Some(batch) = receiver.recv().await {
        batches.push(batch);
    }
    stream.await.unwrap().unwrap();
    assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), [100, 5]);
    assert_eq!(
        batches[0][0],
        [
            Value::Int64("9007199254740993".into()),
            Value::Decimal("-9007199254740993.0100".into()),
            Value::Text("Movement λ".into()),
            Value::Temporal("2020-03-01T00:02:03.1234567+05:30".into()),
        ]
    );

    let statements = vec![
        format!("CREATE TABLE dbo.{to} {shape}"),
        format!("CREATE INDEX ix_{prefix} ON dbo.{to} (label DESC)"),
    ];
    assert!(matches!(
        destination.movement_apply_schema(&statements).await,
        MovementCommit::Committed
    ));
    let mut fresh = Session::connect(fixture()).await.unwrap();
    let target = fresh
        .objects_matching(0, 10, &to, Some("dbo"), true)
        .await
        .unwrap()
        .items
        .remove(0);
    let target_table = fresh.grid_table(target.id).await.unwrap();
    let schema = fresh.movement_schema(&target_table).await.unwrap();
    assert!(!schema.unsupported);
    assert_eq!(schema.indexes[0][0], Value::Text(format!("ix_{prefix}")));
    assert_eq!(schema.indexes[0][3], Value::Bool(true));
    if let Some(readonly) = read_fixture() {
        let mut reader = Session::connect(readonly).await.unwrap();
        let table = reader.grid_table(target.id).await.unwrap();
        assert!(reader.movement_schema(&table).await.unwrap().unsupported);
    }

    let mut destination = Session::connect(fixture()).await.unwrap();
    let columns = ["id", "amount", "label", "observed"]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    for batch in &batches {
        let plan = GridPlan::movement(&target_table, &columns, batch).unwrap();
        let receipt = destination.grid_apply(&plan).await;
        assert_eq!(
            receipt.state,
            TableApplyState::Committed,
            "{:?}",
            receipt.error
        );
        assert_eq!(
            fresh
                .movement_verify(&target_table, &columns, batch)
                .await
                .unwrap(),
            batch.len() as u64
        );
    }
    let mut current = Vec::new();
    Session::connect(fixture())
        .await
        .unwrap()
        .movement_observe(
            &target_table,
            &columns,
            &[
                vec![batches[0][0][0].clone()],
                vec![Value::Int64("0".into())],
            ],
            |row| current.push(row),
        )
        .await
        .unwrap();
    assert_eq!(current, [Some(batches[0][0].clone()), None]);

    run(
        &mut fresh,
        &format!(
            "CREATE TABLE dbo.{wide} (id bigint PRIMARY KEY, data nvarchar(max));
             INSERT INTO dbo.{wide} VALUES (1, REPLICATE(CAST(N'λ' AS nvarchar(max)), 600000));"
        ),
    )
    .await;
    let wide_id = fresh
        .objects_matching(0, 1, &wide, Some("dbo"), true)
        .await
        .unwrap()
        .items[0]
        .id;
    let wide_table = fresh.grid_table(wide_id).await.unwrap();
    let (output, mut input) = mpsc::channel(1);
    assert!(matches!(
        fresh
            .movement_stream_with_limits(&wide_table, output, 1_048_576)
            .await,
        Err(MovementReadError::RowBytes(1_048_576))
    ));
    assert!(input.try_recv().is_err());

    let ddl = vec![
        format!("CREATE TABLE dbo.{absent} (id int PRIMARY KEY)"),
        format!("CREATE TABLE dbo.{absent} (id int PRIMARY KEY)"),
    ];
    let rejected = destination.movement_apply_schema(&ddl).await;
    assert!(
        matches!(
            rejected,
            MovementCommit::Rejected(datastratum_sqlserver::Error {
                number: Some(2714),
                ..
            })
        ),
        "{rejected:?}"
    );
    let mut fresh = Session::connect(fixture()).await.unwrap();
    assert!(
        fresh
            .objects_matching(0, 10, &absent, Some("dbo"), true)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    run(
        &mut fresh,
        &format!(
            "CREATE TRIGGER dbo.tr_{prefix} ON dbo.{to} AFTER INSERT AS BEGIN
        SET NOCOUNT ON; UPDATE t SET amount=0 FROM dbo.{to} t JOIN inserted i ON t.id=i.id; END;"
        ),
    )
    .await;
    let table = fresh.grid_table(target.id).await.unwrap();
    let mut unexpected = batches[0][0].clone();
    unexpected[0] = Value::Int64("8000000000000001".into());
    let plan = GridPlan::movement(&table, &columns, &[unexpected.clone()]).unwrap();
    let result = fresh.grid_apply(&plan).await;
    assert_eq!(result.state, TableApplyState::Conflict);
    let mut fresh = Session::connect(fixture()).await.unwrap();
    assert_eq!(
        fresh
            .movement_verify(&table, &columns, &[unexpected])
            .await
            .unwrap(),
        0
    );
    run(
        &mut fresh,
        &format!("DROP TABLE dbo.{to}, dbo.{from}, dbo.{wide};"),
    )
    .await;
}
