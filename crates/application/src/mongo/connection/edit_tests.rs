use super::*;
use datastratum_core::{Document, MongoEqualityFilter};
use datastratum_mongodb::{
    DocumentCursor,
    edit::{self, EditOutcome, Int64Capture, ObservedField, UpdatePermission},
};
use mongodb::Database;
use mongodb::bson::{RawDocumentBuf, oid::ObjectId, rawdoc};
use std::{fs, path::Path};

const ORIGINAL: i64 = 9_007_199_254_740_993;
const PROPOSED: i64 = ORIGINAL + 2;
const ID: &str = "000000000000000000000001";
const COLLECTION: &str = "activity";

async fn gate(root: &Path, name: &str) {
    fs::write(root.join(format!("{name}.request")), []).unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        while !root.join(format!("{name}.ok")).exists() {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("independent fixture verification did not complete");
}

async fn capture(db: &Database, id: &str) -> Document {
    let filter = MongoEqualityFilter {
        field: "_id".into(),
        value_ejson: format!(r#"{{"$oid":"{id}"}}"#),
    };
    let mut cursor = DocumentCursor::open(db, COLLECTION, Some(&filter))
        .await
        .unwrap();
    let mut page = cursor.page(1).await.unwrap();
    assert_eq!(page.documents.len(), 1);
    page.documents.remove(0)
}

// Another client changes the captured document using raw BSON so duplicate
// names survive both fixture writes and the independent byte comparison.
async fn concurrent_raw_bson(writer: &MongoConnection) {
    use mongodb::bson::{Decimal128, RawArrayBuf, RawBson};
    let peer = Client::with_options(writer.options.clone()).unwrap();
    let records = peer
        .database(writer.database_name())
        .collection::<RawDocumentBuf>(COLLECTION);
    let id = "000000000000000000000002";
    let q = doc! {"_id":ObjectId::parse_str(id).unwrap()};
    let ordinary = records.find_one(q.clone()).await.unwrap().unwrap();
    let captured =
        Int64Capture::from_document(&capture(&writer.database, id).await, "negative").unwrap();
    let final_value = i64::MIN;
    let mut unusual = ordinary.clone();
    unusual.append("repeated", 1_i32);
    unusual.append("repeated", 2_i32);
    unusual.append("nanPayload", f64::from_bits(0x7ff8_0000_0000_cafe));
    unusual.append("deprecated", RawBson::Undefined);
    unusual.append("symbol", RawBson::Symbol("legacy".into()));
    unusual.append("decimalBits", Decimal128::from_bytes([0x12; 16]));
    records.replace_one(q.clone(), &unusual).await.unwrap();
    let before = records.find_one(q.clone()).await.unwrap().unwrap();
    assert!(
        before.as_bytes() == unusual.as_bytes(),
        "fixture did not install exact raw siblings"
    );
    let mut needle = b"\x12negative\0".to_vec();
    needle.extend(captured.original().to_le_bytes());
    let offsets: Vec<_> = before
        .as_bytes()
        .windows(needle.len())
        .enumerate()
        .filter(|(_, v)| *v == needle)
        .map(|(i, _)| i + needle.len() - 8)
        .collect();
    let [offset] = offsets.as_slice() else {
        panic!("fixture Int64 must occur at one byte offset");
    };
    let mut expected = before.as_bytes().to_vec();
    expected[*offset..*offset + 8].copy_from_slice(&final_value.to_le_bytes());
    assert_eq!(
        writer.apply_int64(COLLECTION, &captured, final_value).await,
        EditOutcome::Applied
    );
    let after = records.find_one(q.clone()).await.unwrap().unwrap();
    assert!(
        after.as_bytes() == expected,
        "MongoDB changed unselected sibling BSON bytes"
    );

    let mut duplicate = ordinary.clone();
    duplicate.append("negative", 7_i64);
    records.replace_one(q.clone(), &duplicate).await.unwrap();
    let before = records.find_one(q.clone()).await.unwrap().unwrap();
    assert!(before.as_bytes() == duplicate.as_bytes());
    assert_eq!(
        writer.apply_int64(COLLECTION, &captured, final_value).await,
        EditOutcome::Conflict
    );
    assert!(
        records
            .find_one(q.clone())
            .await
            .unwrap()
            .unwrap()
            .as_bytes()
            == before.as_bytes()
    );
    // Both values fit easily within the verification budget. A duplicate key
    // prevents faithful Extended JSON display even when nested inside an array.
    let mut embedded = rawdoc! {"repeated": 1_i32};
    embedded.append("repeated", 2_i32);
    let mut array = RawArrayBuf::new();
    array.push(embedded.clone());
    for value in [RawBson::Document(embedded), RawBson::Array(array)] {
        let mut replacement = rawdoc! {"_id": ObjectId::parse_str(id).unwrap()};
        replacement.append("negative", value);
        assert!(replacement.as_bytes().len() < 100);
        records.replace_one(q.clone(), &replacement).await.unwrap();
        let installed = records.find_one(q.clone()).await.unwrap().unwrap();
        assert!(installed.as_bytes() == replacement.as_bytes());
        assert!(
            matches!(
                writer.observe_int64_fresh(COLLECTION, &captured).await,
                Err(Error::Database(datastratum_mongodb::Error::InvalidResponse))
            ),
            "a small changed value with duplicate keys requires a projection error"
        );
    }
    records.replace_one(q, &ordinary).await.unwrap();
    peer.shutdown().await;
}

#[tokio::test]
#[ignore = "requires scripts/check-mongo-edit-native.py and a disposable authenticated TLS MongoDB"]
async fn guarded_write_and_fresh_observation() {
    let root = PathBuf::from(env::var_os("DS_MONGO_EDIT_PROOF").unwrap());
    let writer = connection_from_environment(ConnectionMode::VerifiedTls, Uuid::new_v4()).unwrap();
    writer.verify().await.unwrap();
    assert_eq!(writer.database_user(), "ds_edit_one");
    assert_eq!(
        writer.update_permission(COLLECTION).await,
        UpdatePermission::Allowed
    );
    assert_eq!(
        writer.update_permission("counts_only").await,
        UpdatePermission::Denied
    );
    let mut reader_options = writer.options.clone();
    let reader_credential = reader_options.credential.as_mut().unwrap();
    reader_credential.username = Some("ds_find_only".into());
    reader_credential.password = Some(read_password(root.join("reader")).unwrap());
    let reader_db = GuardedDatabase::open(reader_options, writer.database_name()).unwrap();
    assert_eq!(
        edit::update_permission(&reader_db, COLLECTION, "ds_find_only", "ds_identity_proof").await,
        UpdatePermission::Denied
    );
    let original = capture(&writer.database, ID).await;
    let wide = Int64Capture::from_document(&original, "wide").unwrap();
    let numeric = Int64Capture::from_document(&original, "numeric").unwrap();
    assert_eq!(wide.original(), ORIGINAL);
    assert_eq!(wide.object_id(), ID);
    assert_eq!(
        edit::apply_int64(&reader_db, COLLECTION, &wide, PROPOSED).await,
        EditOutcome::Denied { code: 13 }
    );
    reader_db.client().clone().shutdown().await;
    gate(&root, "sibling").await;
    assert_eq!(
        writer.apply_int64(COLLECTION, &wide, PROPOSED).await,
        EditOutcome::Applied
    );
    gate(&root, "applied").await;
    assert_eq!(
        writer.apply_int64(COLLECTION, &wide, PROPOSED).await,
        EditOutcome::Conflict
    );
    gate(&root, "coercion").await;
    assert_eq!(
        writer.apply_int64(COLLECTION, &numeric, 11).await,
        EditOutcome::Conflict
    );
    assert_eq!(
        writer.observe_int64(COLLECTION, &numeric).await.unwrap(),
        ObservedField::Other {
            native_type: "Int32".into(),
            display: Some(r#"{"$numberInt":"7"}"#.into())
        }
    );
    let document = capture(&writer.database, ID).await;
    for special in ["literal.path", "$flag"] {
        assert!(Int64Capture::from_document(&document, special).is_err());
    }
    concurrent_raw_bson(&writer).await;
    gate(&root, "large").await;
    assert_eq!(
        writer.observe_int64(COLLECTION, &numeric).await.unwrap(),
        ObservedField::Other {
            native_type: "String".into(),
            display: None
        }
    );
    gate(&root, "missing").await;
    assert_eq!(
        writer.observe_int64(COLLECTION, &numeric).await.unwrap(),
        ObservedField::MissingField
    );
    let absent: RawDocumentBuf =
        rawdoc! {"_id":ObjectId::parse_str("ffffffffffffffffffffffff").unwrap(),"wide":7_i64};
    let missing = Int64Capture::from_document(
        &Document {
            bson: absent.into_bytes(),
            canonical_extended_json: String::new(),
        },
        "wide",
    )
    .unwrap();
    assert_eq!(
        writer.apply_int64(COLLECTION, &missing, 8).await,
        EditOutcome::Conflict
    );
    assert_eq!(
        writer
            .observe_int64_fresh(COLLECTION, &missing)
            .await
            .unwrap(),
        ObservedField::MissingDocument
    );

    let ObservedField::Int64(current) = writer.observe_int64(COLLECTION, &wide).await.unwrap()
    else {
        panic!("missing current field");
    };
    gate(&root, "concern").await;
    assert_eq!(
        writer.apply_int64(COLLECTION, &current, PROPOSED + 1).await,
        EditOutcome::Unknown { code: Some(64) }
    );
    gate(&root, "verify_concern").await;
    let ObservedField::Int64(current) =
        writer.observe_int64_fresh(COLLECTION, &wide).await.unwrap()
    else {
        panic!("wrong new field");
    };
    assert_eq!(current.original(), PROPOSED + 1);
    writer.verify().await.unwrap(); // warm the original client before holding its reply
    gate(&root, "drop_reply").await;
    assert!(matches!(
        writer.apply_int64(COLLECTION, &current, PROPOSED + 2).await,
        EditOutcome::Unknown { .. }
    ));
    gate(&root, "verify_drop").await;
    let ObservedField::Int64(observed) =
        writer.observe_int64_fresh(COLLECTION, &wide).await.unwrap()
    else {
        panic!("wrong fresh result");
    };
    assert_eq!(observed.original(), PROPOSED + 2);
    gate(&root, "verified").await;
    if env::var_os("DS_MONGO_EDIT_REPLICA").is_some() {
        gate(&root, "secondary").await;
        assert!(
            matches!(
                writer.observe_int64_fresh(COLLECTION, &wide).await,
                Err(Error::Database(
                    datastratum_mongodb::Error::PrimaryUnavailable
                ))
            ),
            "verification should refuse a direct secondary"
        );
    }
    writer.close().await.unwrap();
}
