use super::*;
use datastratum_core::MongoEqualityFilter;
use mongodb::bson::{oid::ObjectId, rawdoc};

fn spec() -> MongoAggregateSpec {
    MongoAggregateSpec {
        filter: None,
        group_field: None,
        descending: true,
        limit: 25,
    }
}

#[test]
fn preview_compiles_the_exact_typed_order_and_treats_every_name_as_data() {
    let mut spec = spec();
    spec.group_field = Some("$out.literal".into());
    spec.filter = Some(MongoEqualityFilter {
        field: "$where".into(),
        value_ejson: r#""$$ROOT""#.into(),
    });
    let stages = stages(&spec).unwrap();
    let text = preview(&spec).unwrap();
    let preview: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        preview[0]["$match"]["$expr"]["$and"][0]["$eq"][0]["$type"]["$getField"]["field"]["$literal"],
        "$where"
    );
    assert_eq!(
        preview[0]["$match"]["$expr"]["$and"][1]["$eq"][1]["$literal"],
        "$$ROOT"
    );
    assert_eq!(
        preview[1]["$group"],
        json!({"_id":{"$getField":{"field":{"$literal":"$out.literal"},"input":"$$ROOT"}},"count":{"$sum":{"$numberLong":"1"}}})
    );
    assert_eq!(stages[2], doc! {"$sort":{"count":-1,"_id":1}});
    assert_eq!(stages[3].get_i64("$limit"), Ok(25));
    assert!(text.find(r#""count": {"#).unwrap() < text.rfind(r#""_id": {"#).unwrap());
    assert_eq!(stages.len(), 4);
}

#[test]
fn malformed_fields_scalars_and_limits_are_rejected_before_the_server() {
    let mut spec = spec();
    for limit in [0, 101, u16::MAX] {
        spec.limit = limit;
        assert_eq!(preview(&spec), Err(Error::PageLimit));
    }
    spec.limit = 100;
    for name in [String::new(), "a\0b".to_owned(), "é".repeat(128)] {
        spec.group_field = Some(name);
        assert_eq!(preview(&spec), Err(Error::GroupField));
    }
    spec.group_field = None;
    spec.filter = Some(MongoEqualityFilter {
        field: "n".into(),
        value_ejson: r#"{"$gte":0}"#.into(),
    });
    assert_eq!(preview(&spec), Err(Error::Filter));
}

#[test]
fn output_preserves_literal_objects_raw_types_order_and_large_int64s() {
    let n = 9_007_199_254_740_993_i64;
    let typed = projected_row(&rawdoc! {"_id":n,"count":n}).unwrap();
    assert_eq!(typed.key, n.to_string());
    assert_eq!(typed.count, n.to_string());
    assert_eq!(typed.key_type, "Int64");
    let object =
        projected_row(&rawdoc! {"_id":{"z":1_i64,"a":true,"$numberLong":"7"},"count":1_i64})
            .unwrap();
    assert_eq!(object.key_type, "Document");
    assert_eq!(
        object.key,
        r#"{"z":{"$numberLong":"1"},"a":true,"$numberLong":"7"}"#
    );
    assert_eq!(
        object.canonical_extended_json,
        r#"{"_id":{"z":{"$numberLong":"1"},"a":true,"$numberLong":"7"},"count":{"$numberLong":"1"}}"#
    );
    let id = ObjectId::new();
    assert_eq!(
        projected_row(&rawdoc! {"_id":id,"count":1_i64})
            .unwrap()
            .key,
        id.to_hex()
    );
    let mut duplicated = rawdoc! {"a":true};
    duplicated.append("a", false);
    assert_eq!(
        projected_row(&rawdoc! {"_id":duplicated,"count":1_i64}),
        Err(MongoAggregateEnd::Unrepresentable)
    );
    for record in [
        rawdoc! {"_id":"k","count":1_i32},
        rawdoc! {"_id":1_i32},
        rawdoc! {"_id":true,"count":-1_i64},
    ] {
        assert_eq!(
            projected_row(&record),
            Err(MongoAggregateEnd::Unrepresentable)
        );
    }
}

#[test]
fn a_cancel_request_and_an_external_interruption_alone_do_not_prove_cancellation() {
    for code in [43, 237, 11601] {
        assert_eq!(
            classify_stop(Err(Error::Server(code)), false),
            Err(Error::Server(code))
        );
        assert_eq!(
            classify_stop(Err(Error::Server(code)), true),
            Ok(AggregationOutcome::Cancelled)
        );
    }
    for cause in [
        Error::TimedOut,
        Error::Server(13),
        Error::Server(50),
        Error::Read,
    ] {
        assert_eq!(classify_stop(Err(cause), true), Err(cause));
    }
    let result = MongoAggregateResult {
        rows: Vec::new(),
        end: MongoAggregateEnd::Complete,
    };
    assert_eq!(
        classify_stop(Ok(result.clone()), true),
        Ok(AggregationOutcome::Completed(result))
    );
}
