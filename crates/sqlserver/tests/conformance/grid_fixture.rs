use super::{fixture, run};
use datastratum_core::{
    FilterOperator, TableApplyState, TableEditRequest, TableFieldEdit, TableFilter, TableQuery,
    TableSort, Value,
};
use datastratum_sqlserver::{Session, grid::GridPlan};
use std::collections::HashMap;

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
            "CREATE TABLE dbo.[{keyless}] (data int); INSERT INTO dbo.[{keyless}] VALUES (1),(2); "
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
    let sample = grid
        .grid_page(
            &keyless_table,
            &TableQuery {
                limit: 1,
                ..TableQuery::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(sample.rows.len(), 1);
    assert!(sample.limited && sample.next.is_none());
    assert!(
        !keyless_table
            .info("grid".into(), "editor".into(), "role".into())
            .can_delete
    );
    run(
        &mut editor,
        &format!("DROP TABLE dbo.[{keyless}],{address};"),
    )
    .await;
}
