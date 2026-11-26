use super::*;
use datastratum_core::{MONGO_MAX_DOCUMENT_BYTES, MONGO_MAX_FILTER_BYTES};
use mongodb::bson::{Bson, DateTime, Decimal128, rawdoc};
use serde_json::{Value, json};

fn predicate(field: &str, value: &str) -> Result<BsonDocument, Error> {
    filter::predicate(&MongoEqualityFilter {
        field: field.into(),
        value_ejson: value.into(),
    })
}

#[test]
fn filters_bind_exact_canonical_scalar_types_and_literal_field_names() {
    for (value, kind) in [
        (r#""$field""#, "string"),
        ("true", "bool"),
        ("null", "null"),
        (r#"{"$numberInt":"17"}"#, "int"),
        (r#"{"$numberLong":"9007199254740993"}"#, "long"),
        (r#"{"$numberDouble":"1.0"}"#, "double"),
        (r#"{"$numberDouble":"NaN"}"#, "double"),
        (r#"{"$numberDecimal":"123.4500"}"#, "decimal"),
        (r#"{"$oid":"0123456789abcdef01234567"}"#, "objectId"),
        (r#"{"$date":{"$numberLong":"-1"}}"#, "date"),
        (r#"{"$binary":{"base64":"AP8=","subType":"80"}}"#, "binData"),
    ] {
        let field =
            doc! { "$getField": { "field": { "$literal": "$odd.key" }, "input": "$$ROOT" } };
        let query = predicate("$odd.key", value).unwrap();
        let terms = query
            .get_document("$expr")
            .unwrap()
            .get_array("$and")
            .unwrap();
        assert_eq!(
            terms[0],
            Bson::Document(doc! { "$eq": [{ "$type": field.clone() }, kind] })
        );
        let comparable = terms[1].as_document().unwrap().get_array("$eq").unwrap();
        assert_eq!(&comparable[0], &Bson::Document(field));
        assert_eq!(
            comparable[1]
                .as_document()
                .unwrap()
                .get("$literal")
                .unwrap()
                .clone()
                .into_canonical_extjson(),
            serde_json::from_str::<Value>(value).unwrap()
        );
    }
}

#[test]
fn filters_reject_ambiguous_shapes_and_duplicate_or_unbounded_fields() {
    for value in [
        "9",
        "2.0",
        "[]",
        "{}",
        r#"{"$gt":1}"#,
        r#"{"$numberInt":"01"}"#,
        r#"{"$numberLong":"9","extra":false}"#,
        r#"{"$numberLong":"9","$numberLong":"10"}"#,
        r#"{"$date":"2025-01-01T00:00:00Z"}"#,
        r#"{"$date":{"$numberLong":"0","$numberLong":"1"}}"#,
        r#"{"$binary":{"base64":"AP8=","subType":"80","subType":"00"}}"#,
        r#"{"$numberLong":"9223372036854775808"}"#,
        r#"{"$regularExpression":{"pattern":"x","options":""}}"#,
    ] {
        assert_eq!(predicate("field", value), Err(Error::Filter), "{value}");
    }
    assert!(predicate("", "null").is_err());
    assert!(predicate("nul\0field", "null").is_err());
    assert!(predicate(&"a".repeat(256), "null").is_err());
    assert!(predicate("field", &"x".repeat(MONGO_MAX_FILTER_BYTES + 1)).is_err());
}

#[test]
fn authoritative_bson_and_literal_marker_shapes_survive_projection() {
    let mut raw = RawDocumentBuf::new();
    raw.append("_id", 17_i64);
    raw.append("literal", rawdoc! { "$oid": "ordinary document data" });
    raw.append("odd", rawdoc! { "$binary": { "search": 150_i32 } });
    raw.append("decimal", "123.4500".parse::<Decimal128>().unwrap());
    raw.append("when", DateTime::from_millis(-1));
    let Record::Value(document, encoded) = document::project(&raw).unwrap() else {
        panic!("typed document")
    };
    assert_eq!(document.bson, raw.as_bytes());
    assert_eq!(encoded, serde_json::to_vec(&document).unwrap().len());
    let json: Value = serde_json::from_str(&document.canonical_extended_json).unwrap();
    assert_eq!(json["literal"], json!({ "$oid": "ordinary document data" }));
    assert_eq!(
        json["odd"],
        json!({ "$binary": {"search":{"$numberInt": "150"}} })
    );
    assert_eq!(json["decimal"], json!({ "$numberDecimal": "123.4500" }));
    assert_eq!(json["when"], json!({ "$date": { "$numberLong": "-1" } }));
}

#[test]
fn stops_at_unrepresentable_or_oversize_document_without_truncating_it() {
    assert!(matches!(
        document::project(&rawdoc! { "data": true }),
        Ok(Record::Stop(MongoPageEnd::Unrepresentable))
    ));
    let mut repeated = rawdoc! { "a": 1 };
    repeated.append("a", 2);
    let raw = rawdoc! { "_id": 1, "embedded": repeated };
    assert!(matches!(
        document::project(&raw),
        Ok(Record::Stop(MongoPageEnd::Unrepresentable))
    ));
    let large = rawdoc! { "_id": 2, "text": "a".repeat(MONGO_MAX_DOCUMENT_BYTES) };
    assert!(matches!(
        document::project(&large),
        Ok(Record::Stop(MongoPageEnd::DocumentTooLarge))
    ));
    // Control characters expand in JSON, then again when the canonical
    // projection crosses the wire as a string.
    let wide = rawdoc! { "_id": 3, "text": "\0".repeat(160_000) };
    assert!(wide.as_bytes().len() < MONGO_MAX_DOCUMENT_BYTES);
    assert!(matches!(
        document::project(&wide),
        Ok(Record::Stop(MongoPageEnd::DocumentTooLarge))
    ));
}

#[test]
fn safe_driver_diagnostic_discards_server_detail_and_keeps_numeric_code() {
    let secret = "fixture message containing private details";
    let native = mongodb::error::Error::custom(secret);
    assert_eq!(Error::from(native), Error::Read);
    let command =
        serde_json::from_value(json!({"code":13,"codeName":"Unauthorized","errmsg":secret}))
            .unwrap();
    let error = Error::from(mongodb::error::Error::from(ErrorKind::Command(command)));
    assert_eq!(error, Error::Server(13));
    assert!(error.to_string().contains("13"));
    assert!(!error.to_string().contains(secret));
}
