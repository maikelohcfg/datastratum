//! Timings on the large browsing fixture from `scripts/fixtures/big/mongodb.py`.
//! Run: DS_BIG_MONGO_URI=mongodb://… cargo test --release -p datastratum-mongodb --test big -- --ignored --nocapture
use datastratum_core::{MongoEqualityFilter, MongoGridQuery, MongoGridSort};
use datastratum_mongodb::keyset::{Grid, Window, cancel};
use mongodb::{
    Client, Database,
    bson::{Bson, Document, doc},
};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// A read these measurements never cancel through the flag.
static GO: AtomicBool = AtomicBool::new(false);

const PAGE: u16 = 25;

fn row(step: &str, started: Instant, detail: impl std::fmt::Display) {
    println!("| {step} | {} | {detail} |", started.elapsed().as_millis());
}

async fn deep_id(db: &Database, collection: &str, skip: u64) -> Bson {
    let mut cursor = db
        .collection::<Document>(collection)
        .find(doc! {})
        .sort(doc! {"_id": 1})
        .skip(skip)
        .limit(1)
        .await
        .unwrap();
    assert!(cursor.advance().await.unwrap());
    cursor
        .deserialize_current()
        .unwrap()
        .get("_id")
        .unwrap()
        .clone()
}

async fn walk(db: &Database, label: &str, grid: &Grid, deep: Option<Bson>, count: bool) {
    let t = Instant::now();
    let first = grid
        .read(db, &Window::First, PAGE, "big-measure", &GO)
        .await
        .unwrap();
    row(
        &format!("{label} first page"),
        t,
        format!("{} documents", first.documents.len()),
    );
    if let Some(id) = deep {
        let t = Instant::now();
        let page = grid
            .read(db, &Window::Key(id), PAGE, "big-measure", &GO)
            .await
            .unwrap();
        row(
            &format!("{label} go to key at 5,000,000"),
            t,
            format!("{} documents", page.documents.len()),
        );
        let t = Instant::now();
        let next = grid
            .read(
                db,
                &Window::After(page.last.clone().unwrap()),
                PAGE,
                "big-measure",
                &GO,
            )
            .await
            .unwrap();
        row(
            &format!("{label} Next after it"),
            t,
            format!("{} documents", next.documents.len()),
        );
    }
    let t = Instant::now();
    let last = grid
        .read(db, &Window::Last, PAGE, "big-measure", &GO)
        .await
        .unwrap();
    row(
        &format!("{label} Last"),
        t,
        format!(
            "{} documents, has_next {}",
            last.documents.len(),
            last.has_next
        ),
    );
    let t = Instant::now();
    let previous = grid
        .read(
            db,
            &Window::Before(last.first.clone().unwrap()),
            PAGE,
            "big-measure",
            &GO,
        )
        .await
        .unwrap();
    row(
        &format!("{label} Previous from the end"),
        t,
        format!("{} documents", previous.documents.len()),
    );
    if count {
        let t = Instant::now();
        let total = grid.count(db, "big-measure", &GO).await.unwrap();
        row(&format!("{label} exact count"), t, total);
    }
}

#[tokio::test]
#[ignore = "requires the large MongoDB browsing fixture"]
async fn big_mongo_measure() {
    let client = Client::with_uri_str(std::env::var("DS_BIG_MONGO_URI").unwrap())
        .await
        .unwrap();
    let db = client.database("datastratum_big");
    println!("| step | ms | detail |\n|---|---:|---|");
    for collection in ["numeric_key", "uuid_key", "composite_key", "no_key"] {
        let grid = Grid::new(collection, None, None).unwrap();
        let t = Instant::now();
        let estimate = grid.estimate(&db).await.unwrap();
        row(&format!("{collection} estimate"), t, estimate);
        let t = Instant::now();
        let deep = deep_id(&db, collection, 5_000_000).await;
        row(
            &format!("{collection} server skip to 5,000,000 (for comparison)"),
            t,
            "",
        );
        walk(&db, collection, &grid, Some(deep), true).await;
        // An equality filter on an unindexed field.
        let filter = MongoEqualityFilter {
            field: "flag".into(),
            value_ejson: "true".into(),
        };
        let filtered = Grid::new(collection, Some(&filter), None).unwrap();
        walk(
            &db,
            &format!("{collection} filtered flag = true"),
            &filtered,
            None,
            collection == "numeric_key",
        )
        .await;
    }
    // A custom sort on an unindexed field sorts the whole collection on the server.
    let sorted = MongoGridQuery {
        sort: Some(MongoGridSort {
            field: "label".into(),
            descending: true,
        }),
        comparison: None,
    };
    let grid = Grid::new("numeric_key", None, Some(&sorted)).unwrap();
    walk(
        &db,
        "numeric_key sorted label descending",
        &grid,
        None,
        false,
    )
    .await;
    // Cancel reaches the server: a sorted read is stopped by its comment.
    let reader = db.clone();
    let read = tokio::spawn(async move {
        let grid = Grid::new("uuid_key", None, Some(&sorted)).unwrap();
        let started = Instant::now();
        let result = grid
            .read(&reader, &Window::Last, PAGE, "big-measure-cancel", &GO)
            .await;
        (started.elapsed(), result.is_err())
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let t = Instant::now();
    let mut stopped = 0;
    while stopped == 0 && t.elapsed() < Duration::from_secs(5) {
        stopped = cancel(&db, "big-measure-cancel").await.unwrap();
    }
    let (elapsed, failed) = read.await.unwrap();
    println!(
        "| cancel a sorted Last on uuid_key after 500 ms | {} | {stopped} operation stopped, read ended with an error: {failed} |",
        elapsed.as_millis()
    );
}
