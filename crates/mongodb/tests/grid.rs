use datastratum_core::{
    DiagramPage, MongoEqualityFilter, MongoGridComparison, MongoGridQuery, MongoGridSort,
    MongoGridValue,
};
use datastratum_mongodb::{
    DocumentCursor, diagram,
    edit::{EditOutcome, GuardedDatabase},
    grid::Change,
    inspector, validator,
};
use mongodb::{
    bson::{Bson, Document, doc},
    options::ClientOptions,
};

#[tokio::test]
#[ignore = "requires a disposable loopback MongoDB instance"]
async fn document_grid_and_validator_on_fixture() {
    let port: u16 = std::env::var("DS_GRID_MONGO_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let options =
        ClientOptions::parse(format!("mongodb://127.0.0.1:{port}/?directConnection=true"))
            .await
            .unwrap();
    let database = format!("datastratum_grid_{}", std::process::id());
    let db = GuardedDatabase::open(options, &database).unwrap();
    let collection = db.collection::<Document>("events");
    let compound = doc! {"z":1_i64,"a":"object"};
    collection
        .insert_many([
            doc! {"_id":compound.clone(),"rank":2_i64,"title":"alpha event"},
            doc! {"_id":10_i64,"rank":10_i64,"title":"a second alpha event"},
            doc! {"_id":"10","rank":12_i64,"title":"other event"},
        ])
        .await
        .unwrap();

    let query = MongoGridQuery {
        sort: Some(MongoGridSort {
            field: "rank".into(),
            descending: true,
        }),
        comparison: Some(MongoGridComparison::Contains),
    };
    let filter = MongoEqualityFilter {
        field: "title".into(),
        value_ejson: r#""alpha""#.into(),
    };
    let mut cursor = DocumentCursor::open_grid(&db, "events", Some(&filter), Some(&query))
        .await
        .unwrap();
    let page = cursor.page(10).await.unwrap();
    assert_eq!(page.documents.len(), 2);
    assert_eq!(
        inspector::summary(&page.documents[0])
            .unwrap()
            .identity
            .as_deref(),
        Some(r#"{"$numberLong":"10"}"#)
    );
    let identity = inspector::summary(&page.documents[1])
        .unwrap()
        .identity
        .unwrap();
    assert!(identity.starts_with("bson:"));
    let exact = MongoGridQuery {
        sort: None,
        comparison: Some(MongoGridComparison::Identity),
    };
    let filter = MongoEqualityFilter {
        field: "_id".into(),
        value_ejson: identity,
    };
    let mut cursor = DocumentCursor::open_grid(&db, "events", Some(&filter), Some(&exact))
        .await
        .unwrap();
    let selection = cursor.page(10).await.unwrap();
    assert_eq!(selection.documents.len(), 1);

    let update = Change::update(
        "events",
        &selection.documents[0],
        vec![
            MongoGridValue {
                field: "rank".into(),
                value_ejson: r#"{"$numberLong":"9007199254740993"}"#.into(),
            },
            MongoGridValue {
                field: "title".into(),
                value_ejson: r#""updated""#.into(),
            },
        ],
    )
    .unwrap();
    let delete_original = Change::delete("events", &selection.documents[0]).unwrap();
    assert_eq!(
        datastratum_mongodb::grid::apply(&db, "events", &update).await,
        EditOutcome::Applied
    );
    assert_eq!(
        datastratum_mongodb::grid::apply(&db, "events", &delete_original).await,
        EditOutcome::Conflict
    );
    let current = collection
        .find_one(doc! {"_id":compound.clone()})
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.get_i64("rank"), Ok(9_007_199_254_740_993));
    assert_eq!(current.get_str("title"), Ok("updated"));

    let insert = Change::insert(
        "events",
        vec![MongoGridValue {
            field: "title".into(),
            value_ejson: r#""inserted""#.into(),
        }],
    )
    .unwrap();
    assert_eq!(
        datastratum_mongodb::grid::apply(&db, "events", &insert).await,
        EditOutcome::Applied
    );
    let exact = MongoGridQuery {
        sort: None,
        comparison: Some(MongoGridComparison::Identity),
    };
    let lookup = MongoEqualityFilter {
        field: "_id".into(),
        value_ejson: r#"{"$numberLong":"10"}"#.into(),
    };
    let mut cursor = DocumentCursor::open_grid(&db, "events", Some(&lookup), Some(&exact))
        .await
        .unwrap();
    let selection = cursor.page(10).await.unwrap();
    let delete = Change::delete("events", &selection.documents[0]).unwrap();
    assert_eq!(
        datastratum_mongodb::grid::apply(&db, "events", &delete).await,
        EditOutcome::Applied
    );
    assert!(
        collection
            .find_one(doc! {"_id":Bson::Int64(10)})
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        collection
            .find_one(doc! {"_id":"10"})
            .await
            .unwrap()
            .is_some()
    );

    for index in 0..26 {
        db.create_collection(format!("z-{index:02}")).await.unwrap();
    }
    let capture = validator::read(&db, "z-25").await.unwrap();
    let proposal = validator::proposed(
        r#"{"$jsonSchema":{"bsonType":"object","properties":{"name":{"bsonType":"string"}}}}"#,
    )
    .unwrap();
    assert!(!validator::preview(&db, "z-25", &proposal).await.unwrap());
    assert_eq!(
        validator::apply(&db, "z-25", &capture, &proposal, async || true).await,
        EditOutcome::Applied
    );
    assert_eq!(
        validator::verify(&db, "z-25", &capture, &proposal)
            .await
            .unwrap(),
        "The proposed validator is present."
    );
    assert_eq!(
        validator::apply(&db, "z-25", &capture, &proposal, async || true).await,
        EditOutcome::Conflict
    );

    let first = diagram::live_diagram(&db, &DiagramPage::default())
        .await
        .unwrap();
    let second = diagram::live_diagram(
        &db,
        &DiagramPage {
            after: first.next_after,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(second.objects.iter().any(|object| object.name == "z-25"));
    let match_one = diagram::live_diagram(
        &db,
        &DiagramPage {
            search: "z-25".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(match_one.objects.len(), 1);
    assert_eq!(match_one.objects[0].columns[0].name, "name");
    assert_eq!(
        match_one.objects[0].columns[0].native_type,
        "Declared string"
    );
    assert!(match_one.relationships.is_empty());
    let names = diagram::live_diagram(
        &db,
        &DiagramPage {
            search: "z-25".into(),
            names_only: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(names.objects.len(), 1);
    assert_eq!(names.objects[0].name, "z-25");
    assert!(names.objects[0].columns.is_empty());
    let exact = diagram::live_diagram(
        &db,
        &DiagramPage {
            exact: Some(datastratum_core::DiagramObjectRef::new("", "z-25")),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(exact.objects, match_one.objects);

    db.drop().await.unwrap();
}
