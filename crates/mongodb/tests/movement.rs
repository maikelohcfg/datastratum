use datastratum_core::{MovementRowDisposition as Disposition, MovementWriteMode as Mode};
use datastratum_mongodb::{
    edit::{EditOutcome, GuardedDatabase},
    movement::{Independent, Record, Session},
};
use mongodb::{
    bson::{Decimal128, Document, doc, oid::ObjectId},
    options::ClientOptions,
};

#[tokio::test]
#[ignore = "requires a disposable loopback MongoDB instance"]
async fn guarded_native_movement_preserves_bson_and_collection_definition() {
    let port: u16 = std::env::var("DS_GRID_MONGO_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let options =
        ClientOptions::parse(format!("mongodb://127.0.0.1:{port}/?directConnection=true"))
            .await
            .unwrap();
    let database = format!("datastratum_movement_{}", std::process::id());
    let db = GuardedDatabase::open(options.clone(), &database).unwrap();
    db.run_command(doc! {"create":"source","validator":{"$jsonSchema":{"bsonType":"object","required":["note"]}},
        "validationLevel":"strict","validationAction":"error"}).await.unwrap();
    db.run_command(doc! {"createIndexes":"source","indexes":[{"key":{"rank":-1,"note":1},"name":"ranking","unique":true}]}).await.unwrap();
    let original = doc! {"_id":{"z":1_i64,"b":ObjectId::new()},"rank":9_007_199_254_740_993_i64,
    "note":"original","amount":"392.01000".parse::<Decimal128>().unwrap()};
    db.collection::<Document>("source")
        .insert_one(original.clone())
        .await
        .unwrap();
    let movement = Session::new(&db);
    let source = movement.inspect("source").await.unwrap().unwrap();
    let schema = movement.schema(&source).await.unwrap();
    let preview = schema.preview(&database, "destination").unwrap();
    assert_eq!(preview.len(), 3);
    assert!(preview[0].1.contains("$jsonSchema"));
    assert!(preview[1].1.contains("ranking"));
    assert!(preview[2].1.contains("dropTarget"));
    let outcome = movement
        .apply_schema(&schema, "staging_test", "destination", || async { true })
        .await
        .unwrap();
    assert_eq!(outcome.outcome, EditOutcome::Applied, "{}", outcome.message);
    assert!(movement.inspect("staging_test").await.unwrap().is_none());
    let destination = movement.inspect("destination").await.unwrap().unwrap();
    assert_ne!(source.id(), destination.id());
    assert_eq!(movement.schema(&destination).await.unwrap(), schema);
    assert!(
        movement
            .apply_schema(&schema, "staging_collision", "destination", || async {
                true
            })
            .await
            .is_err()
    );
    assert!(
        movement
            .inspect("staging_collision")
            .await
            .unwrap()
            .is_none()
    );

    let mut reader = movement.reader(&source).await.unwrap();
    let record = reader.next(1024 * 1024).await.unwrap().unwrap();
    assert_eq!(record.body, mongodb::bson::to_vec(&original).unwrap());
    assert!(reader.next(1024 * 1024).await.unwrap().is_none());
    assert_eq!(
        movement.append(&destination, &record).await.unwrap(),
        EditOutcome::Applied
    );
    assert_eq!(
        movement.append(&destination, &record).await.unwrap(),
        EditOutcome::Rejected { code: Some(11000) }
    );
    let independent = Independent::new(GuardedDatabase::open(options.clone(), &database).unwrap());
    assert!(independent.verify(&destination, &record).await.unwrap());
    independent.close().await.unwrap();
    let observed = db
        .collection::<Document>("destination")
        .find_one(doc! {"note":"original"})
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mongodb::bson::to_vec(&observed).unwrap(), record.body);

    assert_eq!(
        movement
            .write_keyed(&destination, &record, Mode::InsertMissing)
            .await
            .unwrap(),
        (EditOutcome::Applied, Some(Disposition::Skipped))
    );
    let target = db.collection::<Document>("destination");
    target
        .update_one(
            doc! {"note":"original"},
            doc! {"$set":{"targetOnly":"retained"}},
        )
        .await
        .unwrap();
    let mut changed = original;
    changed.insert("note", "changed");
    let updated = Record {
        id: record.id.clone(),
        body: mongodb::bson::to_vec(&changed).unwrap(),
    };
    assert_eq!(
        movement
            .write_keyed(&destination, &updated, Mode::UpdateOnly)
            .await
            .unwrap(),
        (EditOutcome::Applied, Some(Disposition::Updated))
    );
    let independent = Independent::new(GuardedDatabase::open(options, &database).unwrap());
    assert!(
        independent
            .verify_keyed(&destination, &updated)
            .await
            .unwrap()
    );
    assert_eq!(
        target
            .find_one(doc! {"note":"changed"})
            .await
            .unwrap()
            .unwrap()
            .get_str("targetOnly"),
        Ok("retained")
    );
    let id = ObjectId::new();
    let missing = Record {
        id: mongodb::bson::to_vec(&doc! {"_id":id}).unwrap(),
        body: mongodb::bson::to_vec(&doc! {"_id":id,"note":"new","rank":1_i64}).unwrap(),
    };
    assert_eq!(
        movement
            .write_keyed(&destination, &missing, Mode::UpdateOnly)
            .await
            .unwrap(),
        (EditOutcome::Applied, Some(Disposition::Skipped))
    );
    assert_eq!(
        movement
            .write_keyed(&destination, &missing, Mode::Upsert)
            .await
            .unwrap(),
        (EditOutcome::Applied, Some(Disposition::Inserted))
    );
    assert!(
        independent
            .verify_keyed(&destination, &missing)
            .await
            .unwrap()
    );
    independent.close().await.unwrap();

    db.collection::<Document>("destination")
        .drop()
        .await
        .unwrap();
    db.run_command(doc! {"create":"destination"}).await.unwrap();
    assert_ne!(
        movement.inspect("destination").await.unwrap().unwrap().id(),
        destination.id()
    );
    assert_eq!(
        movement.append(&destination, &record).await.unwrap(),
        EditOutcome::Conflict
    );
    assert_eq!(
        db.collection::<Document>("destination")
            .count_documents(doc! {})
            .await
            .unwrap(),
        0
    );
    db.drop().await.unwrap();
}
