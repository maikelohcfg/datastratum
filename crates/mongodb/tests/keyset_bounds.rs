//! Proofs, against a real server, that a sorted page whose scan is bounded in index-key
//! space with `min`/`max` and a hint reads exactly the documents today's read does. Both
//! reads are the same `Grid`; the test hook turns the bounds off for one of them. Run with
//! the checkout's fixture and `--features test-hooks`:
//! DS_KEYSET_MONGO_URI=mongodb://user:password@127.0.0.1:port/?authSource=admin
#![cfg(feature = "test-hooks")]
use datastratum_core::{MongoGridQuery, MongoGridSort};
use datastratum_mongodb::keyset::{Bound, Grid, Page, Window};
use mongodb::{
    Client, Database, IndexModel,
    bson::{
        Binary, Bson, DateTime, Decimal128, Document, JavaScriptCodeWithScope, RawDocument, Regex,
        Timestamp, doc, oid::ObjectId, spec::BinarySubtype,
    },
    options::Collation,
};
use std::{collections::BTreeMap, str::FromStr, sync::atomic::AtomicBool};

const PAGE: u16 = 7;
static GO: AtomicBool = AtomicBool::new(false);

fn regex(pattern: &str, options: &str) -> Bson {
    Bson::RegularExpression(Regex {
        pattern: pattern.into(),
        options: options.into(),
    })
}

fn decimal(text: &str) -> Bson {
    Bson::Decimal128(Decimal128::from_str(text).unwrap())
}

/// Every BSON value kind the sort field may hold, with values that compare equal across
/// numeric types. `None` leaves the field out.
fn values() -> Vec<(&'static str, Option<Bson>)> {
    let oid = |n: u8| Bson::ObjectId(ObjectId::from_bytes([n; 12]));
    let binary = |subtype, bytes: &[u8]| {
        Bson::Binary(Binary {
            subtype,
            bytes: bytes.to_vec(),
        })
    };
    vec![
        ("missing", None),
        ("null", Some(Bson::Null)),
        ("undefined", Some(Bson::Undefined)),
        ("minkey", Some(Bson::MinKey)),
        ("maxkey", Some(Bson::MaxKey)),
        ("double NaN", Some(Bson::Double(f64::NAN))),
        ("decimal NaN", Some(decimal("NaN"))),
        ("double -inf", Some(Bson::Double(f64::NEG_INFINITY))),
        ("decimal -inf", Some(decimal("-Infinity"))),
        ("double -0.0", Some(Bson::Double(-0.0))),
        ("double 0.0", Some(Bson::Double(0.0))),
        ("int32 0", Some(Bson::Int32(0))),
        ("int64 0", Some(Bson::Int64(0))),
        ("decimal 0", Some(decimal("0"))),
        ("decimal -0", Some(decimal("-0"))),
        ("decimal 0.00", Some(decimal("0.00"))),
        ("int32 1", Some(Bson::Int32(1))),
        ("int64 1", Some(Bson::Int64(1))),
        ("double 1.0", Some(Bson::Double(1.0))),
        ("decimal 1.0", Some(decimal("1.0"))),
        ("double 0.1", Some(Bson::Double(0.1))),
        ("decimal 0.1", Some(decimal("0.1"))),
        // 34 significant digits: the Double 0.1 rounded to Decimal128's precision.
        (
            "decimal 0.1 in 34 digits",
            Some(decimal("0.1000000000000000055511151231257827")),
        ),
        ("int64 2^53+1", Some(Bson::Int64((1 << 53) + 1))),
        ("double 2^53", Some(Bson::Double(9007199254740992.0))),
        ("decimal 2^53+1", Some(decimal("9007199254740993"))),
        ("int64 max", Some(Bson::Int64(i64::MAX))),
        ("double 2^63", Some(Bson::Double(9223372036854775808.0))),
        ("double 1e300", Some(Bson::Double(1e300))),
        ("double +inf", Some(Bson::Double(f64::INFINITY))),
        ("decimal +inf", Some(decimal("Infinity"))),
        ("string empty", Some(Bson::String(String::new()))),
        ("string A", Some(Bson::String("A".into()))),
        ("string a", Some(Bson::String("a".into()))),
        ("string a\\0", Some(Bson::String("a\0".into()))),
        ("string é", Some(Bson::String("é".into()))),
        ("symbol a", Some(Bson::Symbol("a".into()))),
        ("document empty", Some(Bson::Document(doc! {}))),
        ("document a:1", Some(Bson::Document(doc! { "a": 1 }))),
        ("document a:1.0", Some(Bson::Document(doc! { "a": 1.0 }))),
        (
            "document a:1,b:2",
            Some(Bson::Document(doc! { "a": 1, "b": 2 })),
        ),
        ("document b:1", Some(Bson::Document(doc! { "b": 1 }))),
        (
            "document a:null",
            Some(Bson::Document(doc! { "a": Bson::Null })),
        ),
        // Nested undefined is the same class of value as the top-level one.
        (
            "document a:undefined",
            Some(Bson::Document(doc! { "a": Bson::Undefined })),
        ),
        // Arrays inside a document: not multikey, compared whole by both orders.
        ("document a:[1]", Some(Bson::Document(doc! { "a": [1] }))),
        (
            "document a:[1,2]",
            Some(Bson::Document(doc! { "a": [1, 2] })),
        ),
        ("binary 0 empty", Some(binary(BinarySubtype::Generic, &[]))),
        ("binary 0 ab", Some(binary(BinarySubtype::Generic, b"ab"))),
        ("binary 4 ab", Some(binary(BinarySubtype::Uuid, b"ab"))),
        ("binary 0 abc", Some(binary(BinarySubtype::Generic, b"abc"))),
        ("objectid 1", Some(oid(1))),
        ("objectid 2", Some(oid(2))),
        ("bool false", Some(Bson::Boolean(false))),
        ("bool true", Some(Bson::Boolean(true))),
        ("date -1", Some(Bson::DateTime(DateTime::from_millis(-1)))),
        ("date 0", Some(Bson::DateTime(DateTime::from_millis(0)))),
        (
            "date now",
            Some(Bson::DateTime(DateTime::from_millis(1_766_000_000_000))),
        ),
        (
            "timestamp 1,1",
            Some(Bson::Timestamp(Timestamp {
                time: 1,
                increment: 1,
            })),
        ),
        (
            "timestamp 2,0",
            Some(Bson::Timestamp(Timestamp {
                time: 2,
                increment: 0,
            })),
        ),
        ("regex a", Some(regex("a", ""))),
        ("regex a/i", Some(regex("a", "i"))),
        ("regex b", Some(regex("b", ""))),
        ("code", Some(Bson::JavaScriptCode("1".into()))),
        (
            "code with scope",
            Some(Bson::JavaScriptCodeWithScope(JavaScriptCodeWithScope {
                code: "1".into(),
                scope: doc! {},
            })),
        ),
    ]
}

/// A unique `_id` of one of several BSON types.
fn id(n: usize) -> Bson {
    match n % 6 {
        0 => Bson::Int32(n as i32),
        1 => Bson::String(format!("s{n:04}")),
        2 => Bson::ObjectId(ObjectId::from_bytes({
            let mut bytes = [0; 12];
            bytes[8..].copy_from_slice(&(n as u32).to_be_bytes());
            bytes
        })),
        3 => Bson::Document(doc! { "t": (n % 3) as i32, "n": n as i64 }),
        4 => Bson::Double(n as f64 + 0.5),
        _ => Bson::Int64(n as i64 * 1000),
    }
}

fn ids(page: &Page) -> Vec<Bson> {
    page.documents
        .iter()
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

fn query(descending: bool) -> MongoGridQuery {
    MongoGridQuery {
        sort: Some(MongoGridSort {
            field: "v".into(),
            descending,
        }),
        comparison: None,
    }
}

/// What a page shows, for comparing two reads.
#[derive(Debug, PartialEq)]
struct Shown {
    ids: Vec<Bson>,
    has_next: bool,
    has_previous: bool,
}

async fn read(grid: &Grid, db: &Database, window: &Window, limit: u16) -> Result<Shown, String> {
    grid.read(db, window, limit, "keyset-bounds", &GO)
        .await
        .map(|page| Shown {
            ids: ids(&page),
            has_next: page.has_next,
            has_previous: page.has_previous,
        })
        .map_err(|error| error.to_string())
}

/// A walk that does not end within this many pages is going in circles.
const STEPS: usize = 2000;

/// Every document in reading order, walked with Next from First and with Previous from
/// Last, and each document's order values for use as a boundary. A walk that repeats a
/// page boundary stops there and says so in `notes`.
async fn walk(
    grid: &Grid,
    db: &Database,
    notes: &mut Vec<String>,
) -> (Vec<Bson>, Vec<Bson>, Vec<(Bson, Bound)>) {
    let mut forward = Vec::new();
    let mut page = grid
        .read(db, &Window::First, PAGE, "walk", &GO)
        .await
        .unwrap();
    for step in 0.. {
        forward.extend(ids(&page));
        if !page.has_next {
            break;
        }
        if step == STEPS {
            notes.push(format!("Next walk did not end after {STEPS} pages"));
            break;
        }
        let after = Window::After(page.last.clone().unwrap());
        page = grid.read(db, &after, PAGE, "walk", &GO).await.unwrap();
    }
    let mut backward = Vec::new();
    let mut page = grid
        .read(db, &Window::Last, PAGE, "walk", &GO)
        .await
        .unwrap();
    for step in 0.. {
        let mut chunk = ids(&page);
        chunk.extend(backward);
        backward = chunk;
        if !page.has_previous {
            break;
        }
        if step == STEPS {
            notes.push(format!("Previous walk did not end after {STEPS} pages"));
            break;
        }
        let before = Window::Before(page.first.clone().unwrap());
        page = grid.read(db, &before, PAGE, "walk", &GO).await.unwrap();
    }
    let mut bounds: Vec<(Bson, Bound)> = Vec::new();
    let mut page = grid.read(db, &Window::First, 1, "walk", &GO).await.unwrap();
    loop {
        let id = ids(&page)[0].clone();
        if bounds.iter().any(|(seen, _)| *seen == id) {
            notes.push(format!("Next by one document came back to {id:?}"));
            break;
        }
        bounds.push((id, page.first.clone().unwrap()));
        if !page.has_next {
            break;
        }
        let after = Window::After(page.last.clone().unwrap());
        page = grid.read(db, &after, 1, "walk", &GO).await.unwrap();
    }
    (forward, backward, bounds)
}

/// The server's own order for the same sort, for checking today's read.
async fn server_order(db: &Database, collection: &str, descending: bool) -> Vec<Bson> {
    let direction = if descending { -1 } else { 1 };
    let mut cursor = db
        .collection::<Document>(collection)
        .find(doc! {})
        .sort(doc! { "v": direction, "_id": direction })
        .collation(Collation::builder().locale("simple").build())
        .projection(doc! { "_id": 1 })
        .await
        .unwrap();
    let mut order = Vec::new();
    while cursor.advance().await.unwrap() {
        order.push(Bson::try_from(cursor.current().get("_id").unwrap().unwrap()).unwrap());
    }
    order
}

/// The label of the document with this `_id`.
type Labels = BTreeMap<String, &'static str>;
fn key(id: &Bson) -> String {
    format!("{id:?}")
}

/// Compares the bounded and the unbounded read of one collection in both sort directions,
/// from every document as the boundary. Returns the mismatches found, as text.
async fn compare(db: &Database, collection: &str, index: &str, labels: &Labels) -> Vec<String> {
    let mut found = Vec::new();
    for descending in [false, true] {
        let bounded = Grid::new(collection, None, Some(&query(descending))).unwrap();
        let unbounded = Grid::new(collection, None, Some(&query(descending))).unwrap();
        unbounded.read_unbounded(true);
        let server = server_order(db, collection, descending).await;
        let label = |id: &Bson| labels.get(&key(id)).copied().unwrap_or("?");
        let direction = if descending {
            "descending"
        } else {
            "ascending"
        };
        let mut notes = Vec::new();
        let (forward, backward, bounds) = walk(&unbounded, db, &mut notes).await;
        for note in notes.drain(..) {
            found.push(format!("{collection} {direction}: today's read: {note}"));
        }
        if forward != server {
            let at = forward.iter().zip(&server).position(|(a, b)| a != b);
            found.push(format!(
                "{collection} {direction}: today's Next walk ({} documents) differs from the server's sort ({}) at {at:?}: {:?} where the server has {:?}",
                forward.len(),
                server.len(),
                at.map(|i| label(&forward[i])),
                at.map(|i| label(&server[i]))
            ));
        }
        if backward != forward {
            found.push(format!(
                "{collection} {direction}: today's Previous walk differs from its Next walk"
            ));
        }
        let (b_forward, b_backward, _) = walk(&bounded, db, &mut notes).await;
        for note in notes.drain(..) {
            found.push(format!("{collection} {direction}: bounded read: {note}"));
        }
        assert_eq!(
            bounded.bounding_index().as_deref(),
            Some(index),
            "{collection} {direction}: the bounded read did not use {index}"
        );
        if b_forward != forward || b_backward != backward {
            found.push(format!(
                "{collection} {direction}: the bounded walks differ from today's"
            ));
        }
        let mut checked = 0;
        for (id, bound) in &bounds {
            for window in [
                Window::After(bound.clone()),
                Window::Before(bound.clone()),
                Window::From(bound.clone()),
                Window::Key(id.clone()),
            ] {
                let today = read(&unbounded, db, &window, PAGE).await;
                let limited = read(&bounded, db, &window, PAGE).await;
                checked += 1;
                if today != limited {
                    found.push(format!(
                        "{collection} {direction}: {} at {} ({}): today {today:?}, bounded {limited:?}",
                        match window {
                            Window::After(_) => "Next",
                            Window::Before(_) => "Previous",
                            Window::From(_) => "Refresh",
                            Window::Key(_) => "Go to _id",
                            _ => unreachable!(),
                        },
                        key(id),
                        label(id)
                    ));
                }
            }
        }
        let today = read(&unbounded, db, &Window::Last, PAGE).await;
        let limited = read(&bounded, db, &Window::Last, PAGE).await;
        if today != limited {
            found.push(format!("{collection} {direction}: Last differs"));
        }
        println!(
            "{collection} {direction}: {} documents, {checked} boundary pages compared on each read",
            forward.len()
        );
    }
    found
}

async fn setup(db: &Database, documents: Vec<Document>) {
    for (collection, direction) in [("ascending_index", 1), ("descending_index", -1)] {
        let events = db.collection::<Document>(collection);
        events.drop().await.unwrap();
        events
            .create_index(
                IndexModel::builder()
                    .keys(doc! { "v": direction, "_id": direction })
                    .build(),
            )
            .await
            .unwrap();
        events.insert_many(documents.clone()).await.unwrap();
    }
}

async fn database() -> (Client, Database) {
    let uri = std::env::var("DS_KEYSET_MONGO_URI").unwrap();
    let client = Client::with_uri_str(&uri).await.unwrap();
    let db = client.database(&format!("datastratum_bounds_{}", std::process::id()));
    let version = db
        .run_command(doc! { "buildInfo": 1 })
        .await
        .unwrap()
        .get_str("version")
        .unwrap()
        .to_owned();
    println!(
        "MongoDB {version}, {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    (client, db)
}

#[tokio::test]
#[ignore = "requires the disposable loopback MongoDB fixture"]
async fn bounded_pages_match_todays_pages_for_every_bson_type() {
    let (_client, db) = database().await;
    let mut documents = Vec::new();
    let mut labels = Labels::new();
    let mut n = 0;
    for (label, value) in values() {
        // Three documents per value, so every value ties, with _ids of mixed types.
        for _ in 0..3 {
            let mut document = doc! { "_id": id(n) };
            if let Some(value) = &value {
                document.insert("v", value.clone());
            }
            labels.insert(key(&id(n)), label);
            documents.push(document);
            n += 1;
        }
    }
    // The two `_id`s that are the top and bottom of every index key, in a tie of `v`
    // with ordinary `_id`s: the boundary of an inclusive page scanned down the index.
    for (label, id) in [("_id maxkey", Bson::MaxKey), ("_id minkey", Bson::MinKey)] {
        labels.insert(key(&id), label);
        documents.push(doc! { "_id": id, "v": 1 });
    }
    setup(&db, documents).await;
    let mut found = compare(&db, "ascending_index", "v_1__id_1", &labels).await;
    found.extend(compare(&db, "descending_index", "v_-1__id_-1", &labels).await);
    db.drop().await.unwrap();
    for line in &found {
        println!("FINDING {line}");
    }
    assert!(found.is_empty(), "{} mismatches", found.len());
}

/// xorshift64*, so the data is the same on every run without a new dependency.
struct Seeded(u64);
impl Seeded {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[tokio::test]
#[ignore = "requires the disposable loopback MongoDB fixture"]
async fn bounded_pages_match_todays_pages_on_seeded_random_data() {
    let (_client, db) = database().await;
    let kinds = values();
    let mut random = Seeded(0x5EED_D474_57A7_0001);
    let mut documents = Vec::new();
    let mut labels = Labels::new();
    for n in 0..600 {
        let mut document = doc! { "_id": id(n) };
        // Half the documents take a value from the list, so exact ties across types are
        // common; the rest take small random numbers and strings of several types.
        let label = match random.below(8) {
            0..=3 => {
                let (label, value) = &kinds[random.below(kinds.len() as u64) as usize];
                if let Some(value) = value {
                    document.insert("v", value.clone());
                }
                *label
            }
            4 => {
                document.insert("v", Bson::Int32(random.below(20) as i32 - 10));
                "random int32"
            }
            5 => {
                document.insert("v", Bson::Double((random.below(40) as f64 - 20.0) / 2.0));
                "random double"
            }
            6 => {
                document.insert("v", decimal(&format!("{}.5", random.below(20) as i64 - 10)));
                "random decimal"
            }
            _ => {
                document.insert("v", Bson::String(format!("k{}", random.below(30))));
                "random string"
            }
        };
        labels.insert(key(&id(n)), label);
        documents.push(document);
    }
    setup(&db, documents).await;
    let mut found = compare(&db, "ascending_index", "v_1__id_1", &labels).await;
    found.extend(compare(&db, "descending_index", "v_-1__id_-1", &labels).await);
    db.drop().await.unwrap();
    for line in &found {
        println!("FINDING {line}");
    }
    assert!(found.is_empty(), "{} mismatches", found.len());
}

/// How the server reads a stored `undefined` in the sort, in a find filter and in `$expr`:
/// printed, for the report.
#[tokio::test]
#[ignore = "requires the disposable loopback MongoDB fixture"]
async fn how_the_server_orders_undefined() {
    let (_client, db) = database().await;
    let c = db.collection::<Document>("undefined_probe");
    c.drop().await.unwrap();
    c.create_index(
        IndexModel::builder()
            .keys(doc! { "v": 1, "_id": 1 })
            .build(),
    )
    .await
    .unwrap();
    c.insert_many(vec![
        doc! { "_id": 1, "v": Bson::Null },
        doc! { "_id": 2 },
        doc! { "_id": 3, "v": Bson::Undefined },
        doc! { "_id": 4, "v": Bson::MinKey },
        doc! { "_id": 5, "v": 0 },
        doc! { "_id": 6, "v": Bson::Undefined },
        doc! { "_id": 7 },
    ])
    .await
    .unwrap();
    let ids = |docs: Vec<Document>| {
        docs.iter()
            .map(|d| d.get("_id").unwrap().to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    async fn all(
        c: &mongodb::Collection<Document>,
        find: mongodb::action::Find<'_, Document>,
    ) -> Vec<Document> {
        let _ = c;
        let mut cursor = find.await.unwrap();
        let mut out = Vec::new();
        while cursor.advance().await.unwrap() {
            out.push(cursor.deserialize_current().unwrap());
        }
        out
    }
    let probe = c
        .aggregate(vec![doc! { "$project": {
            "t": { "$type": "$v" },
            "ifNull": { "$type": { "$ifNull": ["$v", Bson::Null] } },
            "cmpNull": { "$cmp": [{ "$ifNull": ["$v", Bson::Null] }, { "$literal": Bson::Null }] },
            "cmpUndefined": { "$cmp": [{ "$ifNull": ["$v", Bson::Null] }, { "$literal": Bson::Undefined }] },
            "cmpRaw": { "$cmp": ["$v", { "$literal": Bson::Null }] },
        } }])
        .await
        .unwrap();
    let mut probe = probe;
    while probe.advance().await.unwrap() {
        println!("expr {}", probe.deserialize_current().unwrap());
    }
    println!(
        "sort asc  {}",
        ids(all(&c, c.find(doc! {}).sort(doc! { "v": 1, "_id": 1 })).await)
    );
    println!(
        "sort desc {}",
        ids(all(&c, c.find(doc! {}).sort(doc! { "v": -1, "_id": -1 })).await)
    );
    println!(
        "filter v:null {}",
        ids(all(&c, c.find(doc! { "v": Bson::Null })).await)
    );
    println!(
        "min null,3 {}",
        ids(all(
            &c,
            c.find(doc! {})
                .hint(mongodb::options::Hint::Name("v_1__id_1".into()))
                .min(doc! { "v": Bson::Null, "_id": 3 })
        )
        .await)
    );
    println!(
        "min undefined,3 {}",
        ids(all(
            &c,
            c.find(doc! {})
                .hint(mongodb::options::Hint::Name("v_1__id_1".into()))
                .min(doc! { "v": Bson::Undefined, "_id": 3 })
        )
        .await)
    );
    db.drop().await.unwrap();
}

/// The IXSCAN stages of an explained plan.
fn scans<'a>(stage: &'a Bson, out: &mut Vec<&'a Document>) {
    match stage {
        Bson::Document(d) => {
            if d.get_str("stage") == Ok("IXSCAN") {
                out.push(d);
            }
            for (_, value) in d {
                scans(value, out);
            }
        }
        Bson::Array(items) => items.iter().for_each(|item| scans(item, out)),
        _ => {}
    }
}

/// A deep page of a sorted order is read from an index scan that starts at the boundary
/// and examines about a page of keys, for every kind of boundary in both directions.
#[tokio::test]
#[ignore = "requires the disposable loopback MongoDB fixture"]
async fn explain_shows_a_bounded_scan_of_about_a_page() {
    let (_client, db) = database().await;
    const COUNT: i32 = 20_000;
    let documents: Vec<Document> = (0..COUNT).map(|n| doc! { "_id": n, "v": n / 2 }).collect();
    setup(&db, documents).await;
    for (collection, index) in [
        ("ascending_index", "v_1__id_1"),
        ("descending_index", "v_-1__id_-1"),
    ] {
        for descending in [false, true] {
            let grid = Grid::new(collection, None, Some(&query(descending))).unwrap();
            let middle = Window::Key(Bson::Int32(COUNT / 2));
            let page = grid.read(&db, &middle, PAGE, "explain", &GO).await.unwrap();
            let bound = page.first.clone().unwrap();
            for (name, window) in [
                ("Next", Window::After(bound.clone())),
                ("Previous", Window::Before(bound.clone())),
                ("Refresh", Window::From(bound.clone())),
                ("Go to _id", Window::Key(Bson::Int32(COUNT / 2))),
            ] {
                let explained = grid.explain(&db, &window, PAGE).await.unwrap();
                let stats = explained.get_document("executionStats").unwrap();
                let keys = stats
                    .get_i32("totalKeysExamined")
                    .map(i64::from)
                    .or_else(|_| stats.get_i64("totalKeysExamined"))
                    .unwrap();
                let returned = stats.get_i32("nReturned").unwrap();
                let planner =
                    Bson::Document(explained.get_document("queryPlanner").unwrap().clone());
                let mut found = Vec::new();
                scans(&planner, &mut found);
                let scan = found.first().expect("an index scan");
                let direction = if descending {
                    "descending"
                } else {
                    "ascending"
                };
                println!(
                    "{collection} {direction} {name}: {index} {} {}, keys examined {keys}, returned {returned}, bounds {}",
                    scan.get_str("direction").unwrap_or("?"),
                    scan.get_document("indexBounds")
                        .map(|b| b.to_string())
                        .unwrap_or_default(),
                    explained
                        .get_document("command")
                        .map(|c| format!("min {:?} max {:?}", c.get("min"), c.get("max")))
                        .unwrap_or_default(),
                );
                assert_eq!(scan.get_str("indexName"), Ok(index));
                assert_eq!(returned, i32::from(PAGE) + 1);
                // The page and the one it checks for more, the boundary and, on a scan
                // down from an inclusive boundary, the rest of its value's documents.
                assert!(keys <= i64::from(PAGE) + 4, "{keys} keys examined");
            }
            grid.read_unbounded(true);
            let explained = grid
                .explain(&db, &Window::After(bound.clone()), PAGE)
                .await
                .unwrap();
            let keys = explained
                .get_document("executionStats")
                .unwrap()
                .get_i32("totalKeysExamined")
                .unwrap();
            println!(
                "{collection} {} Next without bounds: keys examined {keys}",
                if descending {
                    "descending"
                } else {
                    "ascending"
                }
            );
        }
    }
    db.drop().await.unwrap();
}

/// An index dropped after the check: the hinted read is refused, and the page is read
/// again without bounds, as when no index qualified.
#[tokio::test]
#[ignore = "requires the disposable loopback MongoDB fixture"]
async fn a_dropped_index_reads_the_page_without_bounds() {
    let (_client, db) = database().await;
    let documents: Vec<Document> = (0..100).map(|n| doc! { "_id": n, "v": n % 10 }).collect();
    setup(&db, documents).await;
    let grid = Grid::new("ascending_index", None, Some(&query(false))).unwrap();
    let first = grid
        .read(&db, &Window::First, PAGE, "drop", &GO)
        .await
        .unwrap();
    assert_eq!(grid.bounding_index().as_deref(), Some("v_1__id_1"));
    let after = Window::After(first.last.clone().unwrap());
    let expected = ids(&grid.read(&db, &after, PAGE, "drop", &GO).await.unwrap());
    let c = db.collection::<Document>("ascending_index");
    c.drop_index("v_1__id_1").await.unwrap();
    let refused = c
        .find(doc! {})
        .hint(mongodb::options::Hint::Name("v_1__id_1".into()))
        .min(doc! { "v": 0, "_id": 0 })
        .await
        .err()
        .map(|e| match *e.kind {
            mongodb::error::ErrorKind::Command(ref c) => format!("{} {}", c.code, c.code_name),
            ref other => format!("{other:?}"),
        });
    println!("a hinted find on the dropped index: {refused:?}");
    let again = grid.read(&db, &after, PAGE, "drop", &GO).await.unwrap();
    assert_eq!(ids(&again), expected);
    assert_eq!(grid.bounding_index(), None);
    db.drop().await.unwrap();
}

/// 40 documents `{_id: n, v: n}` under one index on `v` and `_id` in `direction`.
async fn numbered(db: &Database, collection: &str, direction: i32) {
    let c = db.collection::<Document>(collection);
    c.drop().await.unwrap();
    c.create_index(
        IndexModel::builder()
            .keys(doc! { "v": direction, "_id": direction })
            .build(),
    )
    .await
    .unwrap();
    let documents: Vec<Document> = (1..=40).map(|n| doc! { "_id": n, "v": n }).collect();
    c.insert_many(documents).await.unwrap();
}

/// The windows a person reads from a boundary, by name.
fn windows(bound: &Bound, key: Bson) -> [(&'static str, Window); 4] {
    [
        ("Next", Window::After(bound.clone())),
        ("Previous", Window::Before(bound.clone())),
        ("Refresh", Window::From(bound.clone())),
        ("Go to _id", Window::Key(key)),
    ]
}

/// An array written into the sort field after the first page, with its elements below,
/// across or above the boundary (20, 20): every bounded page refuses or shows exactly
/// what today's read does, in both sort directions on both index directions. Each case
/// starts from an index that is not multikey, since the server never clears the mark.
#[tokio::test]
#[ignore = "requires the disposable loopback MongoDB fixture"]
async fn an_array_written_after_the_check_reads_as_todays_read() {
    let (_client, db) = database().await;
    let mut found = Vec::new();
    let mut cases = 0;
    for (collection, direction) in [("ascending_index", 1), ("descending_index", -1)] {
        for descending in [false, true] {
            for (placement, array) in [
                ("below", vec![2, 3]),
                ("across", vec![5, 30]),
                ("above", vec![31, 35]),
            ] {
                for index in 0..4 {
                    numbered(&db, collection, direction).await;
                    let bounded = Grid::new(collection, None, Some(&query(descending))).unwrap();
                    let unbounded = Grid::new(collection, None, Some(&query(descending))).unwrap();
                    unbounded.read_unbounded(true);
                    read(&bounded, &db, &Window::First, PAGE).await.unwrap();
                    read(&unbounded, &db, &Window::First, PAGE).await.unwrap();
                    let at = grid_page(&bounded, &db, &Window::Key(Bson::Int32(20))).await;
                    let bound = at.first.clone().unwrap();
                    assert!(bounded.bounding_index().is_some());
                    db.collection::<Document>(collection)
                        .insert_one(doc! { "_id": 100, "v": array.clone() })
                        .await
                        .unwrap();
                    let (name, window) = windows(&bound, Bson::Int32(20))[index].clone();
                    let today = read(&unbounded, &db, &window, PAGE).await;
                    let limited = read(&bounded, &db, &window, PAGE).await;
                    cases += 1;
                    let direction = if descending {
                        "descending"
                    } else {
                        "ascending"
                    };
                    println!(
                        "{collection} {direction} {placement} {array:?} {name}: today {today:?}, bounded {limited:?}, bound kept {:?}",
                        bounded.bounding_index()
                    );
                    if today != limited {
                        found.push(format!(
                            "{collection} {direction} {placement} {name}: today {today:?}, bounded {limited:?}"
                        ));
                    }
                }
            }
        }
    }
    db.drop().await.unwrap();
    println!("{cases} cases compared");
    for line in &found {
        println!("FINDING {line}");
    }
    assert!(found.is_empty(), "{} mismatches", found.len());
}

async fn grid_page(grid: &Grid, db: &Database, window: &Window) -> Page {
    grid.read(db, window, PAGE, "keyset-bounds", &GO)
        .await
        .unwrap()
}

/// What the server answers for a find hinted to `hint` with a `min`, as text.
async fn hinted(db: &Database, collection: &str, hint: mongodb::options::Hint) -> String {
    let found = db
        .collection::<Document>(collection)
        .find(doc! {})
        .sort(doc! { "v": 1, "_id": 1 })
        .collation(Collation::builder().locale("simple").build())
        .hint(hint)
        .min(doc! { "v": "c", "_id": 2 })
        .limit(6)
        .await;
    let answer = match found {
        Ok(mut cursor) => {
            let mut shown = Vec::new();
            loop {
                match cursor.advance().await {
                    Ok(true) => shown.push(format!(
                        "{}{}",
                        cursor.current().get_i32("_id").unwrap(),
                        cursor.current().get_str("v").unwrap()
                    )),
                    Ok(false) => break Ok(shown),
                    Err(error) => break Err(error),
                }
            }
        }
        Err(error) => Err(error),
    };
    match answer {
        Ok(shown) => format!("{shown:?}"),
        Err(error) => match *error.kind {
            mongodb::error::ErrorKind::Command(ref c) => {
                format!("refused {} {}", c.code, c.code_name)
            }
            ref other => format!("{other:?}"),
        },
    }
}

/// The index that bounded the pages is replaced, after the check, by one of the same name
/// with another key order, a non-simple collation or a partial filter, or is hidden:
/// every bounded page shows exactly what today's read does, and the server's answer to a
/// hinted find by name and by key pattern is printed for each.
#[tokio::test]
#[ignore = "requires the disposable loopback MongoDB fixture"]
async fn a_replaced_index_reads_as_todays_read() {
    let (_client, db) = database().await;
    let letters = ["a", "B", "c", "D", "e", "F", "g", "H", "i", "J"];
    let mut found = Vec::new();
    for kind in [
        "other key order",
        "collation en/2",
        "partial _id >= 20",
        "hidden",
    ] {
        for descending in [false, true] {
            for index in 0..4 {
                let c = db.collection::<Document>("replaced");
                c.drop().await.unwrap();
                c.create_index(
                    IndexModel::builder()
                        .keys(doc! { "v": 1, "_id": 1 })
                        .build(),
                )
                .await
                .unwrap();
                let documents: Vec<Document> = (0..40)
                    .map(|n| doc! { "_id": n, "v": letters[n as usize % 10] })
                    .collect();
                c.insert_many(documents).await.unwrap();
                let bounded = Grid::new("replaced", None, Some(&query(descending))).unwrap();
                let unbounded = Grid::new("replaced", None, Some(&query(descending))).unwrap();
                unbounded.read_unbounded(true);
                read(&bounded, &db, &Window::First, PAGE).await.unwrap();
                read(&unbounded, &db, &Window::First, PAGE).await.unwrap();
                let at = grid_page(&bounded, &db, &Window::Key(Bson::Int32(2))).await;
                let bound = at.first.clone().unwrap();
                assert_eq!(bounded.bounding_index().as_deref(), Some("v_1__id_1"));
                if kind == "hidden" {
                    db.run_command(doc! { "collMod": "replaced", "index": { "name": "v_1__id_1", "hidden": true } })
                        .await
                        .unwrap();
                } else {
                    c.drop_index("v_1__id_1").await.unwrap();
                    let (keys, options) = match kind {
                        "other key order" => (doc! { "v": 1, "_id": -1 }, doc! {}),
                        "collation en/2" => (
                            doc! { "v": 1, "_id": 1 },
                            doc! { "collation": { "locale": "en", "strength": 2 } },
                        ),
                        _ => (
                            doc! { "v": 1, "_id": 1 },
                            doc! { "partialFilterExpression": { "_id": { "$gte": 20 } } },
                        ),
                    };
                    let mut spec = doc! { "key": keys, "name": "v_1__id_1" };
                    spec.extend(options);
                    db.run_command(doc! { "createIndexes": "replaced", "indexes": [spec] })
                        .await
                        .unwrap();
                }
                if index == 0 && !descending {
                    println!(
                        "{kind}: a find hinted by name: {}",
                        hinted(
                            &db,
                            "replaced",
                            mongodb::options::Hint::Name("v_1__id_1".into())
                        )
                        .await
                    );
                    println!(
                        "{kind}: a find hinted by key pattern: {}",
                        hinted(
                            &db,
                            "replaced",
                            mongodb::options::Hint::Keys(doc! { "v": 1, "_id": 1 })
                        )
                        .await
                    );
                }
                let (name, window) = windows(&bound, Bson::Int32(2))[index].clone();
                let today = read(&unbounded, &db, &window, PAGE).await;
                let limited = read(&bounded, &db, &window, PAGE).await;
                let direction = if descending {
                    "descending"
                } else {
                    "ascending"
                };
                println!(
                    "{kind} {direction} {name}: today {today:?}, bounded {limited:?}, bound kept {:?}",
                    bounded.bounding_index()
                );
                if today != limited {
                    found.push(format!(
                        "{kind} {direction} {name}: today {today:?}, bounded {limited:?}"
                    ));
                }
            }
        }
    }
    db.drop().await.unwrap();
    for line in &found {
        println!("FINDING {line}");
    }
    assert!(found.is_empty(), "{} mismatches", found.len());
}
