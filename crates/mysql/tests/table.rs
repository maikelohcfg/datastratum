use datastratum_core::Value;
use datastratum_mysql::{CatalogObject, Family, MysqlConnection, TableApply, TableFailure};
use std::{cell::Cell, env, fs, path::Path};
use tokio::time::{Duration, sleep, timeout};

fn table(name: &str) -> CatalogObject {
    CatalogObject {
        name: name.into(),
        object_type: "BASE TABLE".into(),
        engine: Some("InnoDB".into()),
    }
}
async fn phase(root: &Path, name: &str) {
    fs::write(root.join(name), "").unwrap();
    timeout(Duration::from_secs(12), async {
        while !root.join(format!("{name}.ok")).exists() {
            sleep(Duration::from_millis(15)).await
        }
    })
    .await
    .unwrap();
}
const INITIAL: &str = "12345678901234567890.123456789012345678";
const DESIRED: &str = "12345678901234567890.123456789012345679";
const AFTER: &str = "12345678901234567890.123456789012345680";
#[tokio::test]
#[ignore = "requires scripts/check-mysql-table-native.py and its verified-TLS database fixture"]
async fn reviewed_table_data() {
    let directory = env::var("DS_TABLE_ROOT").unwrap();
    let root = Path::new(&directory);
    let family = if env::var("DS_TABLE_FAMILY").unwrap() == "mysql" {
        Family::Mysql
    } else {
        Family::Mariadb
    };
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let password = fs::read_to_string(root.join("reader")).unwrap();
    let port = env::var("DS_TABLE_PORT").unwrap().parse().unwrap();
    let open = |user| {
        MysqlConnection::connect_for_editor(
            family,
            "127.0.0.1",
            port,
            "datastratum_fixture",
            user,
            password.trim_end().as_bytes(),
            Some(&ca),
        )
    };
    let target = table("fixture_type_samples");
    let mut r = open("ds_profile_reader").await.unwrap();
    let part = r.table_page(&target, None).await.unwrap();
    assert_eq!(part.rows.len(), 2);
    assert!(part.read_only.is_some());
    assert_eq!(part.key, Some(0));
    assert!(part.review(0, 2, "1").is_err());
    // Composite, keyless, and a view return bounded samples; a column-only account cannot write.
    for name in ["fixture_no_key", "fixture_composite"] {
        let p = r.table_page(&table(name), None).await.unwrap();
        assert!(p.key.is_none() && p.next.is_none() && p.read_only.is_some());
    }
    let view = CatalogObject {
        name: "fixture_view".into(),
        object_type: "VIEW".into(),
        engine: None,
    };
    assert!(r.table_page(&view, None).await.unwrap().read_only.is_some());
    let generated = r
        .table_page(&table("fixture_generated"), None)
        .await
        .unwrap();
    assert!(!generated.columns[2].editable);
    let mut partial = open("ds_table_partial").await.unwrap();
    let hidden = partial
        .table_page(&table("fixture_secret"), None)
        .await
        .unwrap();
    assert!(hidden.read_only.is_some() && hidden.key.is_none());
    partial.close().await.unwrap();
    let mut w = open("ds_table_writer").await.unwrap();
    let mut fresh = open("ds_table_writer").await.unwrap();
    let typed = table("fixture_typed_changes");
    for (column, input, expected) in [
        (1, Value::Text("".into()), Value::Text("".into())),
        (
            1,
            Value::Text("A'👋\nB".into()),
            Value::Text("A'👋\nB".into()),
        ),
        (
            2,
            Value::UInt64("16777215".into()),
            Value::UInt64("16777215".into()),
        ),
        (
            3,
            Value::Decimal("-21.5".into()),
            Value::Decimal("-21.500".into()),
        ),
        (
            4,
            Value::Temporal("2028-02-29".into()),
            Value::Temporal("2028-02-29".into()),
        ),
        (
            5,
            Value::Temporal("2028-02-29T23:59:59.5".into()),
            Value::Temporal("2028-02-29 23:59:59.500".into()),
        ),
        (4, Value::Null, Value::Null),
    ] {
        let page = w.table_page(&typed, None).await.unwrap();
        let review = page.review_value(0, column, &input).unwrap();
        assert_eq!(review.proposed_value(), &expected);
        assert!(matches!(
            w.table_apply(&review, || async { true }).await.unwrap(),
            TableApply::Committed
        ));
        let row = fresh.table_verify(&review).await.unwrap().unwrap();
        assert_eq!(row, review.proposed());
        assert_eq!(row[6], None);
    }
    let page = w.table_page(&typed, None).await.unwrap();
    assert!(
        page.review_value(0, 2, &Value::UInt64("16777216".into()))
            .is_err()
    );
    assert!(page.review_value(0, 2, &Value::Null).is_err());
    assert!(
        page.review_value(0, 4, &Value::Temporal("2027-02-29".into()))
            .is_err()
    );
    let trigger = page
        .review_value(0, 1, &Value::Text("trigger".into()))
        .unwrap();
    assert!(w.table_apply(&trigger, || async { true }).await.is_err());
    assert_eq!(
        fresh.table_verify(&trigger).await.unwrap().as_deref(),
        Some(trigger.original())
    );
    let page = w.table_page(&target, None).await.unwrap();
    assert!(page.read_only.is_none(), "{:?}", page.read_only);
    assert_eq!(
        page.columns.iter().map(|c| c.editable).collect::<Vec<_>>(),
        [false, false, true, false, false, false]
    );
    assert_eq!(
        page.rows[0],
        [
            Some(Value::Int64("1".into())),
            Some(Value::UInt64(u64::MAX.to_string())),
            Some(Value::Decimal(INITIAL.into())),
            Some(Value::Bytes(vec![0, 255, 171])),
            Some(Value::Temporal("2024-11-03 01:30:00.123456".into())),
            Some(Value::Null)
        ]
    );
    assert_eq!(page.rows[1][3], Some(Value::Bytes(vec![])));
    assert_eq!(page.rows[1][5], Some(Value::Text("".into())));
    let pg = r.table_page(&table("fixture_pages"), None).await.unwrap();
    assert_eq!(pg.rows.len(), 25);
    assert_eq!(pg.next, Some(Value::UInt64("25".into())));
    let end = r
        .table_page(&table("fixture_pages"), pg.next.as_ref())
        .await
        .unwrap();
    assert_eq!(end.rows.len(), 2);
    assert_eq!(end.rows[1][0], Some(Value::UInt64(u64::MAX.to_string())));
    let incomplete = w.table_page(&table("fixture_big"), None).await.unwrap();
    assert!(incomplete.rows[0][2].is_none() && incomplete.review(0, 1, "4").is_ok());
    let draft = page.review(0, 2, DESIRED).unwrap();
    assert_eq!(draft.bindings().len(), 3);
    assert!(
        draft.with_value(&Value::Decimal("1e2".into())).is_err()
            && draft.with_value(&Value::Decimal(INITIAL.into())).is_err()
    );
    assert!(matches!(
        w.table_verify(&draft).await.unwrap_err().kind,
        TableFailure::Changed
    ));
    assert!(matches!(
        r.table_apply(&draft, || async { true })
            .await
            .unwrap_err()
            .kind,
        TableFailure::Changed
    ));
    assert_eq!(
        fresh.table_verify(&draft).await.unwrap().as_deref(),
        Some(draft.original())
    );
    let compared = w.table_page(&table("fixture_compare"), None).await.unwrap();
    let cmp = compared
        .review_value(0, 5, &Value::Text("reviewed".into()))
        .unwrap();
    let another_field = compared.review(0, 2, DESIRED).unwrap();
    assert!(compared.matches_review(&cmp));
    let removed = compared.review(1, 2, "0").unwrap();
    assert!(!page.matches_review(&removed));
    let locked = w
        .table_page(&table("fixture_lock"), None)
        .await
        .unwrap()
        .review(0, 2, DESIRED)
        .unwrap();
    assert_eq!(
        w.table_apply(&locked, || async {
            phase(root, "locked").await;
            false
        })
        .await
        .unwrap_err()
        .kind,
        TableFailure::Changed
    );
    phase(root, "changed-case").await;
    let TableApply::Conflict(Some(row)) = w.table_apply(&cmp, || async { true }).await.unwrap()
    else {
        panic!("byte-sensitive text comparison missed a change")
    };
    assert_eq!(row[5], Some(Value::Text("case".into())));
    assert!(matches!(
        w.table_apply(&another_field, || async { true })
            .await
            .unwrap(),
        TableApply::Committed
    ));
    assert_eq!(
        fresh.table_verify(&another_field).await.unwrap().unwrap()[5],
        Some(Value::Text("case".into()))
    );
    phase(root, "missing-row").await;
    assert!(matches!(
        w.table_apply(&removed, || async { true }).await.unwrap(),
        TableApply::Conflict(None)
    ));
    phase(root, "concurrent").await;
    let TableApply::Conflict(Some(current)) =
        w.table_apply(&draft, || async { true }).await.unwrap()
    else {
        panic!("missing changed row")
    };
    assert_eq!(current[5], Some(Value::Text("".into())));
    let draft = draft.rebase(current).unwrap();
    // The second callback occurs after the successful guarded UPDATE; veto forces ROLLBACK.
    let permits = Cell::new(0);
    let stopped = w
        .table_apply(&draft, || {
            permits.set(permits.get() + 1);
            std::future::ready(permits.get() == 1)
        })
        .await
        .unwrap_err();
    assert_eq!(stopped.kind, TableFailure::Changed);
    assert_eq!(permits.get(), 2);
    assert_eq!(
        fresh.table_verify(&draft).await.unwrap().as_deref(),
        Some(draft.original())
    );
    let success = w.table_apply(&draft, || async { true }).await.unwrap();
    assert!(matches!(success, TableApply::Committed));
    assert_eq!(
        w.table_read_committed(&draft).await.unwrap().as_deref(),
        Some(draft.proposed())
    );
    assert_eq!(
        fresh.table_verify(&draft).await.unwrap().as_deref(),
        Some(draft.proposed())
    );
    let page = w.table_page(&target, None).await.unwrap();
    let receipt = page.review(0, 2, AFTER).unwrap();
    phase(root, "revoke").await;
    let denied = w
        .table_apply(&receipt, || async { true })
        .await
        .unwrap_err();
    assert!(matches!(denied.code, Some(1142 | 1143)), "{denied:?}");
    assert_eq!(denied.sqlstate.as_deref(), Some("42000"));
    phase(root, "grant").await;
    // Stop the TLS reply only after the guarded write, at the last precommit callback.
    let loss = w
        .table_apply(&receipt, || {
            permits.set(permits.get() + 1);
            let commit = permits.get() == 4;
            async move {
                if commit {
                    phase(root, "commit").await;
                }
                true
            }
        })
        .await
        .unwrap();
    assert!(matches!(loss, TableApply::Unknown(_)));
    assert!(w.table_page(&target, None).await.is_err());
    assert!(w.table_apply(&receipt, || async { true }).await.is_err());
    let _ = w.close().await;
    let mut new = open("ds_table_writer").await.unwrap();
    assert_eq!(
        new.table_verify(&receipt).await.unwrap().as_deref(),
        Some(receipt.proposed())
    );
    phase(root, "shape").await;
    assert_eq!(
        new.table_verify(&receipt).await.unwrap_err().kind,
        TableFailure::Changed
    );
    r.close().await.unwrap();
    fresh.close().await.unwrap();
    new.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires scripts/check-mysql-table-native.py and its verified-TLS database fixture"]
async fn grid_batch_data() {
    use datastratum_core::{
        FilterOperator, MysqlGridFieldEdit, MysqlTableObservation, TableFilter, TableQuery,
        TableSort,
    };
    use datastratum_mysql::TableGridApply;

    let directory = env::var("DS_TABLE_ROOT").unwrap();
    let root = Path::new(&directory);
    let family = if env::var("DS_TABLE_FAMILY").unwrap() == "mysql" {
        Family::Mysql
    } else {
        Family::Mariadb
    };
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let password = fs::read_to_string(root.join("reader")).unwrap();
    let port = env::var("DS_TABLE_PORT").unwrap().parse().unwrap();
    let open = || {
        MysqlConnection::connect_for_editor(
            family,
            "127.0.0.1",
            port,
            "datastratum_fixture",
            "ds_grid_writer",
            password.trim_end().as_bytes(),
            Some(&ca),
        )
    };
    let mut writer = open().await.unwrap();
    let mut fresh = open().await.unwrap();
    check_wide_tables(&mut writer).await;
    let object = table("fixture_grid");
    let text = |value: &str| Value::Text(value.into());
    let temporal = |value: &str| Value::Temporal(value.into());
    let int = |n: i64| Value::Int64(n.to_string());
    let edit = |column, value| MysqlGridFieldEdit { column, value };

    let ordered = TableQuery {
        order: vec![TableSort {
            column: 2,
            descending: true,
            nulls_first: true,
        }],
        limit: 2,
        ..Default::default()
    };
    let first = writer
        .table_grid_page(&object, &ordered, None)
        .await
        .unwrap();
    assert_eq!(first.grid_keys(), &[0, 1]);
    assert_eq!(first.rows[0][2], Some(Value::Null));
    assert_eq!(first.rows[1][2], Some(text("zulu")));
    let second = writer
        .table_grid_page(&object, &ordered, first.grid_next.as_ref())
        .await
        .unwrap();
    assert_eq!(second.rows[0][2], Some(text("Zulu")));
    assert_eq!(second.rows[1][2], Some(text("beta %_ literal")));
    let filtered = TableQuery {
        filters: vec![TableFilter {
            column: 2,
            operator: FilterOperator::Contains,
            value: Some(text("%_")),
        }],
        ..Default::default()
    };
    let results = writer
        .table_grid_page(&object, &filtered, None)
        .await
        .unwrap();
    assert_eq!(results.rows.len(), 1);
    assert_eq!(results.rows[0][2], Some(text("beta %_ literal")));

    let simple = TableQuery::default();
    let page = writer
        .table_grid_page(&object, &simple, None)
        .await
        .unwrap();
    assert!(page.rows[0][4].is_none() && page.rows[0][5].is_none());
    assert!(page.columns[2].editable && page.columns[3].editable);
    assert_eq!(page.columns[6].options, ["draft", "done"]);
    assert_eq!(page.rows[0][7], Some(Value::Bool(false)));
    assert!(page.grid_deletable() && page.grid_insertable());
    let mut rejected = page.grid_batch().unwrap();
    assert_eq!(
        rejected.delete(&page, vec![0]).unwrap_err().kind,
        TableFailure::Invalid
    );

    let mut batch = page.grid_batch().unwrap();
    batch
        .update(&page, 0, edit(2, text("edited twice")))
        .unwrap();
    batch.update(&page, 0, edit(7, Value::Bool(true))).unwrap();
    batch
        .update(&page, 1, edit(3, temporal("2026-12-05 01:02:03.123456")))
        .unwrap();
    assert_eq!(batch.view(false).len(), 2);
    phase(root, "grid_conflict").await;
    let TableGridApply::Conflict {
        id,
        current: Ok(Some(current)),
    } = writer
        .table_grid_apply(&batch, || async { true })
        .await
        .unwrap()
    else {
        panic!("the changed datetime must roll the batch back");
    };
    let after = fresh.table_grid_page(&object, &simple, None).await.unwrap();
    assert_eq!(after.rows[0][2], page.rows[0][2]);
    assert_eq!(after.rows[0][7], Some(Value::Bool(false)));
    batch.rebase(id, current).unwrap();
    assert!(matches!(
        writer
            .table_grid_apply(&batch, || async { true })
            .await
            .unwrap(),
        TableGridApply::Committed { affected_rows: 2 }
    ));
    let after = fresh.table_grid_page(&object, &simple, None).await.unwrap();
    assert_eq!(after.rows[0][2], Some(text("edited twice")));
    assert_eq!(after.rows[0][7], Some(Value::Bool(true)));
    assert_eq!(
        after.rows[1][3],
        Some(temporal("2026-12-05 01:02:03.123456"))
    );

    let standalone = table("fixture_grid_simple");
    let page = writer
        .table_grid_page(&standalone, &simple, None)
        .await
        .unwrap();
    let mut batch = page.grid_batch().unwrap();
    batch
        .update(&page, 0, edit(1, text("kept update")))
        .unwrap();
    batch.delete(&page, vec![0]).unwrap();
    let deletion = batch.view(false)[0].id.parse().unwrap();
    batch.discard(deletion, true).unwrap();
    batch.delete(&page, vec![1]).unwrap();
    batch
        .insert(vec![edit(0, int(3)), edit(1, Value::Null)])
        .unwrap();
    let callbacks = Cell::new(0);
    let TableGridApply::Unknown { evidence, .. } = writer
        .table_grid_apply(&batch, || async {
            callbacks.set(callbacks.get() + 1);
            if callbacks.get() == 4 {
                phase(root, "grid_commit").await;
            }
            true
        })
        .await
        .unwrap()
    else {
        panic!("the dropped COMMIT reply must be unknown");
    };
    let observed = fresh.table_grid_verify(&batch, &evidence).await.unwrap();
    assert_eq!(observed.len(), 3);
    assert!(
        observed
            .iter()
            .all(|row| row.state == MysqlTableObservation::Proposed)
    );
    fresh.close().await.unwrap();
}

async fn check_wide_tables(client: &mut MysqlConnection) {
    use datastratum_core::{FilterOperator, TableFilter, TableQuery};

    let query = TableQuery {
        limit: 1,
        ..Default::default()
    };
    for width in [65, 129, 257] {
        let target = table(&format!("fixture_wide_{width}"));
        let page = client.table_grid_page(&target, &query, None).await.unwrap();
        assert_eq!(page.column_options.len(), width);
        assert_eq!(page.columns.len(), 64);
        assert_eq!(page.columns[63].name, "id");
        assert_eq!(page.grid_keys(), &[63]);
        assert!(page.read_only.is_some());
        assert!(page.grid_batch().is_err());
        assert!(page.columns.iter().all(|field| !field.editable));
        let late = format!("c{}", width - 3);
        let selection = [late, "large_value".into(), "weight".into()];
        let cursor = page.grid_next.as_ref();
        assert_eq!(
            client
                .table_grid_page_with_columns(&target, &query, cursor, Some(&selection))
                .await
                .unwrap_err()
                .kind,
            TableFailure::Changed
        );
        let page = client
            .table_grid_page_with_columns(&target, &query, None, Some(&selection))
            .await
            .unwrap();
        assert_eq!(page.grid_keys(), &[3]);
        assert_eq!(page.rows[0][0], Some(Value::Int64("7".into())));
        assert!(matches!(&page.rows[0][1], Some(Value::Text(text))
            if text.len() == 16_000 && text.bytes().all(|byte| byte == b'x')));
        assert_eq!(page.rows[0][2], None);
        assert_eq!(
            page.rows[0][3],
            Some(Value::Int64("9007199254740993".into()))
        );
        let next = client
            .table_grid_page_with_columns(
                &target,
                &query,
                page.grid_next.as_ref(),
                Some(&selection),
            )
            .await
            .unwrap();
        assert_eq!(next.rows[0][0], Some(Value::Int64("8".into())));
        assert!(next.grid_next.is_none());
        let filtered = TableQuery {
            filters: vec![TableFilter {
                column: 0,
                operator: FilterOperator::Eq,
                value: Some(Value::Int64("8".into())),
            }],
            ..query.clone()
        };
        let page = client
            .table_grid_page_with_columns(&target, &filtered, None, Some(&selection))
            .await
            .unwrap();
        assert_eq!(
            page.rows[0][3],
            Some(Value::Int64("9007199254740994".into()))
        );
    }
    let target = table("fixture_wide_keyless");
    let page = client
        .table_grid_page_with_columns(&target, &query, None, Some(&["c66".into()]))
        .await
        .unwrap();
    assert_eq!(page.rows.len(), 1);
    assert!(page.read_only.is_some() && page.grid_next.is_some());
    assert_eq!(page.column_options.len(), 66);
    assert!(page.grid_keys().is_empty());
    let next = client
        .table_grid_page_with_columns(
            &target,
            &query,
            page.grid_next.as_ref(),
            Some(&["c66".into()]),
        )
        .await
        .unwrap();
    assert_eq!(next.rows, [vec![Some(Value::Int64("2".into()))]]);
    assert!(next.grid_next.is_none());
    let rejected = client
        .table_grid_page_with_columns(&target, &query, None, Some(&["missing".into()]))
        .await
        .unwrap_err();
    assert_eq!(rejected.kind, TableFailure::Invalid);
}

#[tokio::test]
#[ignore = "requires scripts/check-mysql-table-native.py and its verified-TLS database fixture"]
async fn keyless_grid_browses_filters_and_sorts_duplicate_rows() {
    use datastratum_core::{FilterOperator, TableFilter, TableQuery, TableSort};

    let directory = env::var("DS_TABLE_ROOT").unwrap();
    let root = Path::new(&directory);
    let family = if env::var("DS_TABLE_FAMILY").unwrap() == "mysql" {
        Family::Mysql
    } else {
        Family::Mariadb
    };
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let password = fs::read_to_string(root.join("reader")).unwrap();
    let port = env::var("DS_TABLE_PORT").unwrap().parse().unwrap();
    let mut client = MysqlConnection::connect_for_editor(
        family,
        "127.0.0.1",
        port,
        "datastratum_fixture",
        "ds_grid_writer",
        password.trim_end().as_bytes(),
        Some(&ca),
    )
    .await
    .unwrap();
    let target = table("fixture_grid_keyless");
    let query = TableQuery {
        filters: vec![TableFilter {
            column: 1,
            operator: FilterOperator::Contains,
            value: Some(Value::Text("%_".into())),
        }],
        order: vec![TableSort {
            column: 0,
            descending: true,
            nulls_first: false,
        }],
        limit: 2,
    };
    let first = client.table_grid_page(&target, &query, None).await.unwrap();
    let number = |n: i64| Some(Value::Int64(n.to_string()));
    assert_eq!(
        first.rows.iter().map(|r| r[0].clone()).collect::<Vec<_>>(),
        [number(3), number(2)]
    );
    let cursor = first.grid_next.as_ref().unwrap();
    assert!(first.grid_keys().is_empty() && !first.grid_insertable() && !first.grid_deletable());
    assert!(
        first
            .read_only
            .as_deref()
            .unwrap()
            .contains("no declared primary key")
    );
    assert!(
        first
            .columns
            .iter()
            .all(|column| !column.editable && !column.insertable)
    );
    assert!(first.grid_batch().is_err());
    assert!(first.review_value(0, 0, &Value::Int64("1".into())).is_err());
    let second = client
        .table_grid_page(&target, &query, Some(cursor))
        .await
        .unwrap();
    assert_eq!(
        second.rows,
        [
            first.rows[1].clone(),
            vec![Some(Value::Null), Some(Value::Text("%_".into()))]
        ]
    );
    assert!(second.grid_next.is_none());
    assert_eq!(
        client
            .table_grid_page(&target, &query, None)
            .await
            .unwrap()
            .rows,
        first.rows
    );
    assert_eq!(
        client
            .table_grid_page(&target, &TableQuery::default(), Some(cursor))
            .await
            .unwrap_err()
            .kind,
        TableFailure::Changed
    );
    client.close().await.unwrap();
}
