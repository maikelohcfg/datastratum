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

#[test]
fn editor_pages_cross_storage_boundaries_and_preserve_exact_row_order_and_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = ResultStore::new(
        dir.path(),
        Limits {
            memory_per_result: 18_000,
            ..Limits::default()
        },
    );
    let context = owner("paging");
    let rows: Vec<_> = (1..=1_260)
        .map(|n| vec![Value::Text(format!("{n}\n{}", "\\".repeat(n % 7)))])
        .collect();
    store.open_paged(context.clone(), 55_000).unwrap();
    for chunk in rows.chunks(137) {
        store
            .append(
                &context,
                ResultPage {
                    rows: chunk.to_vec(),
                    encoded_bytes: serde_json::to_vec(chunk).unwrap().len(),
                },
            )
            .unwrap();
    }
    assert!(store.summary(&context).unwrap().spill_bytes > 0);
    let (first, page) = store.editor_page(&context, 0, 1000).unwrap();
    assert_eq!((first.rows, first.page_count), (0..1000, 2));
    assert_eq!(page.rows, rows[..1000]);
    assert_eq!(
        page.encoded_bytes,
        serde_json::to_vec(&page.rows).unwrap().len()
    );
    let (last, page) = store.editor_page(&context, 1, 1000).unwrap();
    assert_eq!((last.rows, last.page_count), (1000..1260, 2));
    assert_eq!(page.rows, rows[1000..]);
    assert_eq!(
        page.encoded_bytes,
        serde_json::to_vec(&page.rows).unwrap().len()
    );
    let (small, page) = store.editor_page(&context, 5, 25).unwrap();
    assert_eq!((small.rows, small.page_count), (125..150, 51));
    assert_eq!(page.rows, rows[125..150]);
    assert!(matches!(
        store.editor_page(&context, 0, 51),
        Err(Error::PageMissing)
    ));
    let mut different = context.clone();
    different.session_id.push_str("-other");
    assert!(matches!(
        store.editor_page(&different, 0, 25),
        Err(Error::Unavailable)
    ));
}

#[test]
fn editor_pages_reflow_byte_limited_chunks_without_dropping_rows() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = ResultStore::new(dir.path(), Limits::default());
    let context = owner("wide");
    let narrow = page("ok");
    let wide = page(&"x".repeat(1000));
    let cap = wide.encoded_bytes + 2 * (narrow.encoded_bytes - 1);
    store.open_paged(context.clone(), cap).unwrap();
    let order = [narrow.clone(), wide, narrow.clone(), narrow];
    for part in &order {
        store.append(&context, part.clone()).unwrap();
    }
    let (first, page) = store.editor_page(&context, 0, 1000).unwrap();
    assert_eq!(
        (first.rows, first.page_count, page.encoded_bytes),
        (0..3, 2, cap)
    );
    assert_eq!(
        page.rows,
        order[..3]
            .iter()
            .flat_map(|p| p.rows.clone())
            .collect::<Vec<_>>()
    );
    let (tail, page) = store.editor_page(&context, 1, 25).unwrap();
    assert_eq!((tail.rows, tail.page_count), (3..4, 2));
    assert_eq!(page, order[3]);
}
