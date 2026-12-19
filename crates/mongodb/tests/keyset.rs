//! Keyset pages in both directions against a real server. Run with the checkout's
//! fixture: DS_KEYSET_MONGO_URI=mongodb://user:password@127.0.0.1:port/?authSource=admin
use datastratum_core::{MongoGridQuery, MongoGridSort};
use datastratum_mongodb::keyset::{Grid, Window, cancel, key_value};
use mongodb::{
    Client,
    bson::{Bson, Document, RawDocument, doc, oid::ObjectId},
};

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
            order.insert("_id", 1);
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
            .read(&db, &Window::First, 3, "keyset-test")
            .await
            .unwrap();
        loop {
            forward.extend(ids(&page.documents));
            if !page.has_next {
                break;
            }
            page = grid
                .read(&db, &Window::After(page.last.unwrap()), 3, "keyset-test")
                .await
                .unwrap();
        }
        assert_eq!(forward, expected, "forward {sort:?}");
        let mut backward = Vec::new();
        let mut page = grid
            .read(&db, &Window::Last, 3, "keyset-test")
            .await
            .unwrap();
        loop {
            backward.splice(0..0, ids(&page.documents));
            if !page.has_previous {
                break;
            }
            page = grid
                .read(&db, &Window::Before(page.first.unwrap()), 3, "keyset-test")
                .await
                .unwrap();
        }
        assert_eq!(backward, expected, "backward {sort:?}");
        let at = 17;
        let page = grid
            .read(&db, &Window::Key(expected[at].clone()), 3, "keyset-test")
            .await
            .unwrap();
        assert_eq!(ids(&page.documents), expected[at..at + 3]);
        assert_eq!(grid.count(&db, "keyset-test").await.unwrap(), 40);
    }
    let grid = Grid::new("events", None, None).unwrap();
    assert!(
        grid.read(&db, &Window::Key(key_value("missing").unwrap()), 3, "k")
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
