//! Keyset pages in both directions against a real server. Run with the checkout's
//! fixture: DS_KEYSET_MONGO_URI=mongodb://user:password@127.0.0.1:port/?authSource=admin
use datastratum_core::{MongoEqualityFilter, MongoGridQuery, MongoGridSort};
use datastratum_mongodb::{
    Error,
    keyset::{Grid, Window, cancel, key_value},
};
use mongodb::{
    Client,
    bson::{Bson, Document, RawDocument, doc, oid::ObjectId},
};
use std::sync::atomic::AtomicBool;

fn ids(page: &[datastratum_core::Document]) -> Vec<Bson> {
    page.iter()
        .map(|d| {
            Bson::try_from(
                RawDocument::from_bytes(&d.bson)
                    .unwrap()
                    .get("_id")
                    .unwrap()
                    .unwrap(),
            )
            .unwrap()
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires the disposable loopback MongoDB fixture"]
async fn keyset_pages_match_server_order_in_both_directions() {
    let uri = std::env::var("DS_KEYSET_MONGO_URI").unwrap();
    let client = Client::with_uri_str(&uri).await.unwrap();
    let db = client.database(&format!("datastratum_keyset_{}", std::process::id()));
    let go = AtomicBool::new(false);
    let events = db.collection::<Document>("events");
    let mut docs = Vec::new();
    // Mixed _id types, ties, null and missing values, and numbers of every numeric type.
    for i in 0..40_i64 {
        let id = match i % 4 {
            0 => Bson::Int64(i),
            1 => Bson::String(format!("s{i:02}")),
            2 => Bson::ObjectId(ObjectId::from_bytes([i as u8; 12])),
            _ => Bson::Document(doc! { "tenant": (i % 3) as i32, "seq": i }),
        };
        let mut d = doc! { "_id": id, "n": i };
        match i % 7 {
            0 => {}
            1 => {
                d.insert("rank", Bson::Null);
            }
            2 => {
                d.insert("rank", Bson::Int32((i % 5) as i32));
            }
            3 => {
                d.insert("rank", Bson::Double((i % 5) as f64));
            }
            4 => {
                d.insert("rank", Bson::String(format!("r{}", i % 3)));
            }
            5 => {
                d.insert("rank", Bson::Int64(i % 5));
            }
            _ => {
                d.insert("rank", Bson::Boolean(i % 2 == 0));
            }
        }
        docs.push(d);
    }
    events.insert_many(docs).await.unwrap();
    for sort in [
        None,
        Some(MongoGridSort {
            field: "_id".into(),
            descending: true,
        }),
        Some(MongoGridSort {
            field: "rank".into(),
            descending: false,
        }),
        Some(MongoGridSort {
            field: "rank".into(),
            descending: true,
        }),
    ] {
        let mut order = Document::new();
        if let Some(sort) = &sort {
            order.insert(&sort.field, if sort.descending { -1 } else { 1 });
        }
        if !order.contains_key("_id") {
            // Ties on the sort field follow its direction.
            let descending = sort.as_ref().is_some_and(|sort| sort.descending);
            order.insert("_id", if descending { -1 } else { 1 });
        }
        let mut cursor = events
            .find(doc! {})
            .sort(order)
            .collation(
                mongodb::options::Collation::builder()
                    .locale("simple")
                    .build(),
            )
            .await
            .unwrap();
        let mut expected: Vec<Bson> = Vec::new();
        while cursor.advance().await.unwrap() {
            expected.push(
                cursor
                    .deserialize_current()
                    .unwrap()
                    .get("_id")
                    .unwrap()
                    .clone(),
            );
        }
        let query = MongoGridQuery {
            sort: sort.clone(),
            comparison: None,
        };
        let grid = Grid::new("events", None, Some(&query)).unwrap();
        let mut forward = Vec::new();
        let mut page = grid
            .read(&db, &Window::First, 3, "keyset-test", &go)
            .await
            .unwrap();
        loop {
            forward.extend(ids(&page.documents));
            if !page.has_next {
                break;
            }
            page = grid
                .read(
                    &db,
                    &Window::After(page.last.unwrap()),
                    3,
                    "keyset-test",
                    &go,
                )
                .await
                .unwrap();
        }
        assert_eq!(forward, expected, "forward {sort:?}");
        let mut backward = Vec::new();
        let mut page = grid
            .read(&db, &Window::Last, 3, "keyset-test", &go)
            .await
            .unwrap();
        loop {
            backward.splice(0..0, ids(&page.documents));
            if !page.has_previous {
                break;
            }
            page = grid
                .read(
                    &db,
                    &Window::Before(page.first.unwrap()),
                    3,
                    "keyset-test",
                    &go,
                )
                .await
                .unwrap();
        }
        assert_eq!(backward, expected, "backward {sort:?}");
        let at = 17;
        let page = grid
            .read(
                &db,
                &Window::Key(expected[at].clone()),
                3,
                "keyset-test",
                &go,
            )
            .await
            .unwrap();
        assert_eq!(ids(&page.documents), expected[at..at + 3]);
        assert_eq!(grid.count(&db, "keyset-test", &go).await.unwrap(), 40);
    }
    let grid = Grid::new("events", None, None).unwrap();
    assert!(
        grid.read(
            &db,
            &Window::Key(key_value("missing").unwrap()),
            3,
            "k",
            &go
        )
        .await
        .is_err()
    );
    assert_eq!(grid.estimate(&db).await.unwrap(), 40);
    assert_eq!(key_value("12").unwrap(), Bson::Int64(12));
    assert_eq!(key_value("\"12\"").unwrap(), Bson::String("12".into()));
    assert!(matches!(
        key_value("0102030405060708090a0b0c").unwrap(),
        Bson::ObjectId(_)
    ));

    // A cancelled read makes no server call.
    let stop = AtomicBool::new(true);
    let grid = Grid::new("events", None, None).unwrap();
    assert!(matches!(
        grid.read(&db, &Window::First, 3, "k", &stop).await,
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        grid.count(&db, "k", &stop).await,
        Err(Error::Cancelled)
    ));

    // A sort field that holds an array is refused in both directions and from either
    // end, because find orders an array by one element and $expr by the whole value.
    // Without that check, Next would skip or repeat documents.
    let arrays = db.collection::<Document>("arrays");
    let mut docs: Vec<Document> = (1..=20_i64)
        .map(|i| doc! { "_id": i, "v": i, "group": "plain" })
        .collect();
    docs.push(doc! { "_id": 100_i64, "v": [1, 2], "group": "array" });
    arrays.insert_many(docs).await.unwrap();
    for descending in [false, true] {
        let query = MongoGridQuery {
            sort: Some(MongoGridSort {
                field: "v".into(),
                descending,
            }),
            comparison: None,
        };
        for window in [Window::First, Window::Last, Window::Key(Bson::Int64(5))] {
            let grid = Grid::new("arrays", None, Some(&query)).unwrap();
            assert!(
                matches!(
                    grid.read(&db, &window, 3, "keyset-test", &go).await,
                    Err(Error::SortArray)
                ),
                "{window:?} descending {descending}"
            );
        }
        // Sorting by _id is unaffected, and a filter that leaves out the array pages.
        let by_id = Grid::new("arrays", None, None).unwrap();
        assert_eq!(
            by_id
                .read(&db, &Window::First, 3, "keyset-test", &go)
                .await
                .unwrap()
                .documents
                .len(),
            3
        );
        let plain = MongoEqualityFilter {
            field: "group".into(),
            value_ejson: "\"plain\"".into(),
        };
        let grid = Grid::new("arrays", Some(&plain), Some(&query)).unwrap();
        let mut walked = Vec::new();
        let mut page = grid
            .read(&db, &Window::First, 3, "keyset-test", &go)
            .await
            .unwrap();
        loop {
            walked.extend(ids(&page.documents));
            if !page.has_next {
                break;
            }
            page = grid
                .read(
                    &db,
                    &Window::After(page.last.unwrap()),
                    3,
                    "keyset-test",
                    &go,
                )
                .await
                .unwrap();
        }
        let mut expected: Vec<Bson> = (1..=20_i64).map(Bson::Int64).collect();
        if descending {
            expected.reverse();
        }
        assert_eq!(walked, expected, "filtered walk descending {descending}");
    }
    // A boundary that becomes an array after the first page is refused too.
    let query = MongoGridQuery {
        sort: Some(MongoGridSort {
            field: "v".into(),
            descending: false,
        }),
        comparison: None,
    };
    let plain = MongoEqualityFilter {
        field: "group".into(),
        value_ejson: "\"plain\"".into(),
    };
    let grid = Grid::new("arrays", Some(&plain), Some(&query)).unwrap();
    let first = grid
        .read(&db, &Window::First, 3, "keyset-test", &go)
        .await
        .unwrap();
    arrays
        .update_one(doc! { "_id": 3_i64 }, doc! { "$set": { "v": [3, 30] } })
        .await
        .unwrap();
    assert!(matches!(
        grid.read(
            &db,
            &Window::From(first.first.unwrap()),
            3,
            "keyset-test",
            &go
        )
        .await,
        Err(Error::SortArray)
    ));

    // An index on the sort field that the server reports as not multikey for it proves
    // that no document holds an array there, so the probe, which examines every matching
    // document, is skipped. The profiler records whether the probe ran.
    db.run_command(doc! { "profile": 2 }).await.unwrap();
    let plain: Vec<Document> = (1..=20_i64)
        .map(|i| doc! { "_id": i, "v": i, "group": "plain" })
        .collect();
    let cases: [(&str, Document, Document, Option<Document>, bool); 4] = [
        // A plain index: no probe.
        ("indexed", doc! { "v": 1 }, doc! {}, None, false),
        // A compound index that is multikey only for another field: no probe.
        (
            "compound",
            doc! { "v": -1, "tags": 1 },
            doc! {},
            Some(doc! { "_id": 200_i64, "v": 0_i64, "tags": ["a", "b"], "group": "plain" }),
            false,
        ),
        // An index made multikey by an array that is gone again: the probe runs and
        // finds nothing.
        (
            "was_multikey",
            doc! { "v": 1 },
            doc! {},
            Some(doc! { "_id": 100_i64, "v": [1, 2], "group": "gone" }),
            true,
        ),
        // A partial index leaves out the document with the array, so it is not multikey
        // and proves nothing: the probe runs and refuses the order.
        (
            "partial",
            doc! { "v": 1 },
            doc! { "partialFilterExpression": { "group": "plain" } },
            Some(doc! { "_id": 100_i64, "v": [1, 2], "group": "array" }),
            true,
        ),
    ];
    for (name, key, options, extra, probed) in cases {
        let collection = db.collection::<Document>(name);
        collection.insert_many(plain.clone()).await.unwrap();
        let mut index = doc! { "key": key, "name": "sort_index" };
        index.extend(options);
        db.run_command(doc! { "createIndexes": name, "indexes": [index] })
            .await
            .unwrap();
        if let Some(extra) = extra {
            collection.insert_one(extra).await.unwrap();
        }
        if name == "was_multikey" {
            collection
                .delete_one(doc! { "_id": 100_i64 })
                .await
                .unwrap();
        }
        let query = MongoGridQuery {
            sort: Some(MongoGridSort {
                field: "v".into(),
                descending: false,
            }),
            comparison: None,
        };
        let comment = format!("probe-{name}");
        let grid = Grid::new(name, None, Some(&query)).unwrap();
        let read = grid.read(&db, &Window::First, 3, &comment, &go).await;
        if name == "partial" {
            assert!(matches!(read, Err(Error::SortArray)), "{name}");
        } else {
            assert_eq!(read.unwrap().documents.len(), 3, "{name}");
        }
        let mut profiled = db
            .collection::<Document>("system.profile")
            .find(doc! { "ns": format!("{}.{name}", db.name()), "command.comment": &comment })
            .await
            .unwrap();
        let mut probes = 0;
        while profiled.advance().await.unwrap() {
            let entry = profiled.deserialize_current().unwrap();
            let filter = entry
                .get_document("command")
                .ok()
                .filter(|command| command.contains_key("find"))
                .and_then(|command| command.get_document("filter").ok());
            if filter
                .and_then(|filter| filter.get_document("v").ok())
                .is_some_and(|v| v.contains_key("$type"))
            {
                probes += 1;
            }
        }
        assert_eq!(probes, u64::from(probed), "{name}");
    }
    db.run_command(doc! { "profile": 0 }).await.unwrap();

    // Cancel stops a tagged server operation.
    let slow = db.clone();
    let read = tokio::spawn(async move {
        let mut cursor = slow
            .collection::<Document>("events")
            .find(doc! { "$where": "sleep(100) || true" })
            .comment(Bson::String("keyset-cancel".into()))
            .batch_size(1000)
            .await?;
        while cursor.advance().await? {}
        Ok::<_, mongodb::error::Error>(())
    });
    let mut stopped = 0;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        stopped = cancel(&db, "keyset-cancel").await.unwrap();
        if stopped > 0 {
            break;
        }
    }
    assert!(stopped > 0);
    assert!(read.await.unwrap().is_err());
    db.drop().await.unwrap();
}

/// A read the window can cancel has no time limit. The view below matches nothing after a
/// second per document, so every read scans all forty documents for about forty seconds:
/// a cancellable read is still running past the old 8 s server and 10 s client limits,
/// and Cancel stops it. A read nobody can cancel ends at those limits, as before.
#[tokio::test]
#[ignore = "requires the disposable loopback MongoDB fixture"]
async fn cancellable_reads_run_past_the_old_limits_and_bounded_reads_keep_them() {
    use datastratum_mongodb::keyset::Stop;
    use std::{
        sync::{Arc, atomic::Ordering},
        time::{Duration, Instant},
    };
    let uri = std::env::var("DS_KEYSET_MONGO_URI").unwrap();
    let client = Client::with_uri_str(&uri).await.unwrap();
    let db = client.database(&format!("datastratum_keyset_slow_{}", std::process::id()));
    db.collection::<Document>("rows")
        .insert_many((0..40_i64).map(|i| doc! { "_id": i }))
        .await
        .unwrap();
    db.create_collection("slow")
        .view_on("rows".to_owned())
        .pipeline(vec![doc! { "$match": { "$expr": { "$function": {
        "body": "function() { sleep(1000); return false; }", "args": [], "lang": "js" } } } }])
        .await
        .unwrap();
    let grid = Arc::new(Grid::new("slow", None, None).unwrap());
    let past = Duration::from_secs(11);

    let cancelled = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let read = {
        let (grid, db, cancelled) = (grid.clone(), db.clone(), cancelled.clone());
        tokio::spawn(async move {
            grid.read_until(
                &db,
                &Window::First,
                1,
                "keyset-slow",
                Stop::Cancel(&cancelled),
            )
            .await
            .map(|_| ())
        })
    };
    tokio::time::sleep(past).await;
    if read.is_finished() {
        panic!("the read ended before Cancel: {:?}", read.await.unwrap());
    }
    cancelled.store(true, Ordering::Release);
    let mut stopped = 0;
    for _ in 0..50 {
        stopped = cancel(&db, "keyset-slow").await.unwrap();
        if stopped > 0 || read.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(stopped > 0);
    assert!(read.await.unwrap().is_err());
    assert!(started.elapsed() >= past);

    for counting in [false, true] {
        let started = Instant::now();
        let ended = if counting {
            grid.count_until(&db, "keyset-bounded", Stop::Bounded)
                .await
                .map(|_| ())
        } else {
            grid.read_until(&db, &Window::First, 1, "keyset-bounded", Stop::Bounded)
                .await
                .map(|_| ())
        };
        let elapsed = started.elapsed();
        assert!(
            matches!(ended, Err(Error::Server(50) | Error::TimedOut)),
            "{ended:?}"
        );
        assert!(
            elapsed >= Duration::from_secs(7) && elapsed < Duration::from_secs(12),
            "{elapsed:?}"
        );
    }
    db.drop().await.unwrap();
}
