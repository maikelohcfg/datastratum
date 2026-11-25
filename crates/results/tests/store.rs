use datastratum_core::{OperationContext, OperationState, ResultPage, Value};
use datastratum_results::{Error, Limits, ResultStore};

fn owner(id: &str) -> OperationContext {
    OperationContext {
        operation_id: id.into(),
        connection_id: "connection".into(),
        connection_revision: 1,
        session_id: "editor-1".into(),
    }
}

fn page(value: &str) -> ResultPage {
    let rows = vec![vec![Value::Text(value.to_owned())]];
    ResultPage {
        encoded_bytes: serde_json::to_vec(&rows).unwrap().len(),
        rows,
    }
}

#[test]
fn spills_random_access_pages_and_releases_both_global_quotas() {
    let dir = tempfile::tempdir().unwrap();
    let first = owner("a");
    let second = owner("b");
    let bytes = page("one").encoded_bytes;
    let limits = Limits {
        memory_bytes: bytes,
        memory_per_result: bytes,
        spill_bytes: bytes * 2,
        ..Limits::default()
    };
    let mut store = ResultStore::new(dir.path(), limits);
    store.open(first.clone()).unwrap();
    store.open(second.clone()).unwrap();
    store.append(&first, page("one")).unwrap();
    store.append(&first, page("two")).unwrap();
    store.append(&second, page("aaa")).unwrap();
    assert_eq!(store.page(&first, 1).unwrap(), page("two"));
    assert_eq!(store.page(&first, 0).unwrap(), page("one"));
    assert!(matches!(
        store.append(&second, page("bbb")),
        Err(Error::Quota)
    ));
    assert_eq!(store.summary(&second).unwrap().pages, 1);
    store.release(&first).unwrap();
    store.append(&second, page("bbb")).unwrap();
    store.append(&second, page("ccc")).unwrap();
    assert_eq!(store.page(&second, 2).unwrap(), page("ccc"));
    assert_eq!(store.page(&second, 0).unwrap(), page("aaa"));
    assert_eq!(store.summary(&second).unwrap().rows, 3);
    store
        .finish(&second, OperationState::OutcomeUnknown)
        .unwrap();
    assert!(matches!(
        store.append(&second, page("ddd")),
        Err(Error::Finished)
    ));
    assert!(matches!(
        store.finish(&second, OperationState::Completed),
        Err(Error::Finished)
    ));
    assert_eq!(store.page(&second, 1).unwrap(), page("bbb"));
    store.release(&second).unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn validates_ownership_page_length_and_independent_caps() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = ResultStore::new(
        dir.path(),
        Limits {
            max_results: 1,
            max_pages: 1,
            max_page_rows: 1,
            max_page_bytes: 100,
            ..Limits::default()
        },
    );
    let ctx = owner("a");
    store.open(ctx.clone()).unwrap();
    assert!(matches!(store.open(ctx.clone()), Err(Error::Duplicate)));
    assert!(matches!(store.open(owner("b")), Err(Error::Quota)));
    let mut changed = ctx.clone();
    changed.connection_revision += 1;
    assert!(matches!(store.page(&changed, 0), Err(Error::Unavailable)));
    assert!(matches!(store.release(&changed), Err(Error::Unavailable)));
    let mut forged = page("secret-free synthetic value");
    forged.encoded_bytes = 2;
    assert!(matches!(
        store.append(&ctx, forged),
        Err(Error::InvalidPage)
    ));
    let mut over_bytes = page(&"x".repeat(100));
    over_bytes.encoded_bytes = 2;
    assert!(matches!(store.append(&ctx, over_bytes), Err(Error::Quota)));
    let mut over_rows = page("a");
    over_rows.rows.push(vec![Value::Null]);
    assert!(matches!(store.append(&ctx, over_rows), Err(Error::Quota)));
    store.append(&ctx, page("a")).unwrap();
    assert!(matches!(store.append(&ctx, page("b")), Err(Error::Quota)));
    assert!(matches!(store.page(&ctx, 1), Err(Error::PageMissing)));
}
