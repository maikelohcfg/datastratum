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
