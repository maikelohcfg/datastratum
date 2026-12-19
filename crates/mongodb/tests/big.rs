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

/// What the array probe costs: it looks for a document whose sort field holds an array,
/// so when there is none it examines every document the filter matches.
async fn probe(db: &Database, collection: &str, field: &str) -> String {
    let explained = db
        .run_command(doc! {
            "explain": {
                "find": collection,
                "filter": {field: {"$type": "array"}},
                "projection": {"_id": 1},
                "limit": 1,
            },
            "verbosity": "executionStats",
        })
        .await
        .unwrap();
    let stats = explained.get_document("executionStats").unwrap();
    let number = |key: &str| stats.get(key).map_or("?".into(), |v| v.to_string());
    format!(
        "probe alone: {} ms, {} keys and {} documents examined",
        number("executionTimeMillis"),
        number("totalKeysExamined"),
        number("totalDocsExamined")
    )
}

#[tokio::test]
#[ignore = "requires the large MongoDB browsing fixture"]
async fn big_mongo_sort_probe() {
    let client = Client::with_uri_str(std::env::var("DS_BIG_MONGO_URI").unwrap())
        .await
        .unwrap();
    let db = client.database("datastratum_big");
    let collection = "numeric_key";
    println!("| step | ms | detail |\n|---|---:|---|");
    for index in [
        None,
        Some(doc! {"label": 1}),
        Some(doc! {"label": 1, "_id": 1}),
    ] {
        let state = match &index {
            None => "unindexed".to_owned(),
            Some(key) => format!("index {key}"),
        };
        if let Some(key) = &index {
            let t = Instant::now();
            db.run_command(doc! {
                "createIndexes": collection,
                "indexes": [{"key": key.clone(), "name": "measure_label"}],
            })
            .await
            .unwrap();
            row(&format!("create {state}"), t, "");
        }
        for descending in [false, true] {
            let sorted = MongoGridQuery {
                sort: Some(MongoGridSort {
                    field: "label".into(),
                    descending,
                }),
                comparison: None,
            };
            let order = if descending {
                "descending"
            } else {
                "ascending"
            };
            // A new grid each time, so the array check runs for this first page.
            let grid = Grid::new(collection, None, Some(&sorted)).unwrap();
            let t = Instant::now();
            let first = grid
                .read(&db, &Window::First, PAGE, "big-measure", &GO)
                .await
                .unwrap();
            row(
                &format!("{state}, label {order}: first page"),
                t,
                format!("{} documents", first.documents.len()),
            );
            let t = Instant::now();
            grid.read(
                &db,
                &Window::After(first.last.unwrap()),
                PAGE,
                "big-measure",
                &GO,
            )
            .await
            .unwrap();
            row(&format!("{state}, label {order}: Next"), t, "");
            let t = Instant::now();
            grid.read(&db, &Window::Last, PAGE, "big-measure", &GO)
                .await
                .unwrap();
            row(&format!("{state}, label {order}: Last"), t, "");
        }
        let t = Instant::now();
        let detail = probe(&db, collection, "label").await;
        row(&format!("{state}: probe"), t, detail);
        if index.is_some() {
            db.run_command(doc! {"dropIndexes": collection, "index": "measure_label"})
                .await
                .unwrap();
        }
    }
}

/// Keys and documents the server examined for the finds tagged `comment`, from the
/// profiler.
async fn examined(db: &Database, comment: &str) -> String {
    let mut entries = db
        .collection::<Document>("system.profile")
        .find(doc! {"op": "query", "command.comment": comment})
        .await
        .unwrap();
    let (mut finds, mut keys, mut docs) = (0, 0_i64, 0_i64);
    while entries.advance().await.unwrap() {
        let entry = entries.deserialize_current().unwrap();
        let number = |key: &str| match entry.get(key) {
            Some(Bson::Int32(n)) => *n as i64,
            Some(Bson::Int64(n)) => *n,
            _ => 0,
        };
        finds += 1;
        keys += number("keysExamined");
        docs += number("docsExamined");
    }
    // The recheck before a bounded page: a queryPlanner explain under the same comment.
    let mut explains = db
        .collection::<Document>("system.profile")
        .find(doc! {"op": "command", "command.explain": {"$exists": true}, "command.comment": comment})
        .await
        .unwrap();
    let (mut rechecks, mut millis) = (0, 0_i64);
    while explains.advance().await.unwrap() {
        let entry = explains.deserialize_current().unwrap();
        rechecks += 1;
        millis += match entry.get("millis") {
            Some(Bson::Int32(n)) => *n as i64,
            Some(Bson::Int64(n)) => *n,
            _ => 0,
        };
    }
    let recheck = if rechecks == 0 {
        String::new()
    } else {
        format!("; {rechecks} recheck explain, {millis} ms on the server")
    };
    format!("{finds} finds, {keys} keys and {docs} documents examined{recheck}")
}

/// Whether each page of a label order reads from one index on `{label: 1, _id: 1}`, in
/// both directions and deep in the collection: Go to the 5,000,000th `_id`, then Next and
/// Previous from it, and Last and Previous from the end. Built with `test-hooks`, each
/// order is also read without index bounds, as before they existed.
#[tokio::test]
#[ignore = "requires the large MongoDB browsing fixture"]
async fn big_mongo_sort_deep() {
    let client = Client::with_uri_str(std::env::var("DS_BIG_MONGO_URI").unwrap())
        .await
        .unwrap();
    let db = client.database("datastratum_big");
    let collection = "numeric_key";
    let deep = deep_id(&db, collection, 5_000_000).await;
    db.run_command(doc! {
        "createIndexes": collection,
        "indexes": [{"key": {"label": 1, "_id": 1}, "name": "measure_label"}],
    })
    .await
    .unwrap();
    // Start from an empty profile, so earlier runs do not add to the counts.
    db.run_command(doc! {"profile": 0}).await.unwrap();
    let _ = db.collection::<Document>("system.profile").drop().await;
    db.run_command(doc! {"profile": 2}).await.unwrap();
    println!("| step | ms | detail |\n|---|---:|---|");
    #[cfg(feature = "test-hooks")]
    let reads = [false, true];
    #[cfg(not(feature = "test-hooks"))]
    let reads = [false];
    for (descending, unbounded) in [false, true]
        .into_iter()
        .flat_map(|descending| reads.map(|unbounded| (descending, unbounded)))
    {
        let order = match (descending, unbounded) {
            (false, false) => "ascending",
            (true, false) => "descending",
            (false, true) => "ascending, without bounds",
            (true, true) => "descending, without bounds",
        };
        let sorted = MongoGridQuery {
            sort: Some(MongoGridSort {
                field: "label".into(),
                descending,
            }),
            comparison: None,
        };
        let grid = Grid::new(collection, None, Some(&sorted)).unwrap();
        #[cfg(feature = "test-hooks")]
        grid.read_unbounded(unbounded);
        let _ = unbounded;
        let step = |name: &str| format!("deep-{}-{name}", order.replace([',', ' '], ""));
        let t = Instant::now();
        let first = grid
            .read(&db, &Window::First, PAGE, &step("first"), &GO)
            .await
            .unwrap();
        row(
            &format!("label {order}: first page"),
            t,
            examined(&db, &step("first")).await,
        );
        let t = Instant::now();
        let gone = grid
            .read(&db, &Window::Key(deep.clone()), PAGE, &step("goto"), &GO)
            .await
            .unwrap();
        row(
            &format!("label {order}: go to _id at 5,000,000"),
            t,
            format!(
                "{} documents; {}",
                gone.documents.len(),
                examined(&db, &step("goto")).await
            ),
        );
        let t = Instant::now();
        grid.read(
            &db,
            &Window::After(gone.last.clone().unwrap()),
            PAGE,
            &step("next"),
            &GO,
        )
        .await
        .unwrap();
        row(
            &format!("label {order}: Next after it"),
            t,
            examined(&db, &step("next")).await,
        );
        let t = Instant::now();
        grid.read(
            &db,
            &Window::Before(gone.first.unwrap()),
            PAGE,
            &step("before"),
            &GO,
        )
        .await
        .unwrap();
        row(
            &format!("label {order}: Previous before it"),
            t,
            examined(&db, &step("before")).await,
        );
        let t = Instant::now();
        let last = grid
            .read(&db, &Window::Last, PAGE, &step("last"), &GO)
            .await
            .unwrap();
        row(
            &format!("label {order}: Last"),
            t,
            examined(&db, &step("last")).await,
        );
        let t = Instant::now();
        grid.read(
            &db,
            &Window::Before(last.first.unwrap()),
            PAGE,
            &step("previous"),
            &GO,
        )
        .await
        .unwrap();
        row(
            &format!("label {order}: Previous from the end"),
            t,
            examined(&db, &step("previous")).await,
        );
        drop(first);
    }
    db.run_command(doc! {"profile": 0}).await.unwrap();
    db.run_command(doc! {"dropIndexes": collection, "index": "measure_label"})
        .await
        .unwrap();
}
