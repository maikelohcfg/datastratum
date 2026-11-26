use super::*;
use datastratum_core::{MongoAggregateEnd, MongoAggregateSpec, MongoEqualityFilter};
use datastratum_mongodb::{Error as DriverError, aggregation::AggregationOutcome};
use std::{fs, path::Path};

fn spec(group: Option<&str>) -> MongoAggregateSpec {
    MongoAggregateSpec {
        filter: None,
        group_field: group.map(str::to_owned),
        descending: true,
        limit: 100,
    }
}

async fn run(
    connection: &MongoConnection,
    collection: &str,
    spec: &MongoAggregateSpec,
) -> datastratum_core::MongoAggregateResult {
    let job = connection.aggregation(collection, spec).unwrap();
    let AggregationOutcome::Completed(result) = job.run().await.unwrap() else {
        panic!("unexpected cancellation")
    };
    job.request_cancel();
    assert_eq!(job.run().await, Err(DriverError::AggregateUsed));
    result
}

async fn gate(root: &Path, name: &str) {
    fs::write(root.join(format!("{name}.request")), []).unwrap();
    tokio::time::timeout(Duration::from_secs(25), async {
        while !root.join(format!("{name}.ok")).is_file() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("independent aggregation gate timed out");
}

#[tokio::test]
#[ignore = "requires scripts/check-mongo-aggregation-native.py and a disposable authenticated TLS MongoDB"]
async fn restricted_aggregation() {
    let root = PathBuf::from(env::var_os("DS_MONGO_AGG_PROOF").unwrap());
    let connection =
        connection_from_environment(ConnectionMode::VerifiedTls, Uuid::new_v4()).unwrap();
    connection.verify().await.unwrap();
    let by_tag = spec(Some("tag"));
    let result = run(&connection, "activity", &by_tag).await;
    assert_eq!(result.end, MongoAggregateEnd::Complete);
    let observed: Vec<_> = result
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.key_type.as_str(), r.count.as_str()))
        .collect();
    assert_eq!(
        observed,
        [
            ("null", "Null", "4"),
            (r#""ABC""#, "String", "1"),
            (r#""abc""#, "String", "1")
        ]
    );
    assert_eq!(
        result.rows[1].canonical_extended_json,
        r#"{"_id":"ABC","count":{"$numberLong":"1"}}"#
    );
    let mut matched = by_tag.clone();
    matched.filter = Some(MongoEqualityFilter {
        field: "numeric".into(),
        value_ejson: r#"{"$numberLong":"7"}"#.into(),
    });
    assert_eq!(
        run(&connection, "activity", &matched).await.rows,
        vec![result.rows[1].clone()]
    );
    let mut ascending = by_tag.clone();
    ascending.descending = false;
    ascending.limit = 2;
    assert_eq!(
        run(&connection, "activity", &ascending).await.rows,
        &result.rows[1..]
    );
    for (field, expected) in [("literal.path", r#""dotted""#), ("$label", r#""dollar""#)] {
        let results = run(&connection, "activity", &spec(Some(field))).await;
        assert_eq!(results.rows.len(), 2);
        assert_eq!(results.rows[1].key, expected);
    }
    let literals = run(&connection, "activity", &spec(Some("literal"))).await;
    assert!(
        literals
            .rows
            .iter()
            .any(|r| r.key_type == "Document" && r.key == r#"{"$numberLong":"7"}"#)
    );
    let all = run(&connection, "activity", &spec(None)).await;
    assert_eq!(all.rows.len(), 1);
    assert_eq!(
        (&all.rows[0].key, &all.rows[0].count),
        (&"null".to_owned(), &"6".to_owned())
    );
    let none = run(&connection, "empty_collection", &spec(None)).await;
    assert_eq!(
        (none.rows.len(), none.end),
        (0, MongoAggregateEnd::Complete)
    );
    let refused = connection.aggregation("counts_only", &by_tag).unwrap();
    assert_eq!(refused.run().await, Err(DriverError::Server(13)));
    let hidden = connection
        .aggregation("view_should_stay_hidden", &by_tag)
        .unwrap();
    assert_eq!(hidden.run().await, Err(DriverError::Unavailable));
    let many = run(&connection, "multi_batch", &spec(Some("row"))).await;
    assert_eq!(
        (many.rows.len(), many.end),
        (37, MongoAggregateEnd::Complete)
    );
    assert_eq!(many.rows[36].key, "37");
    let oversized = run(&connection, "oversized", &spec(Some("text"))).await;
    assert_eq!(oversized.end, MongoAggregateEnd::DocumentTooLarge);
    assert_eq!(oversized.rows.len(), 1);
    assert_eq!(oversized.rows[0].count, "2");
    let bounded = run(&connection, "bounded", &spec(Some("key"))).await;
    assert_eq!(bounded.end, MongoAggregateEnd::ByteLimit);
    assert_eq!(bounded.rows.len(), 6);
    for (index, row) in bounded.rows.iter().enumerate() {
        assert!(row.key.starts_with(&format!("\x22{index}")));
        assert_eq!(row.key.len(), 80_003);
    }
    let duplicate = run(&connection, "wire_oversized", &spec(Some("key"))).await;
    assert_eq!(duplicate.end, MongoAggregateEnd::Unrepresentable);
    assert_eq!(duplicate.rows.len(), 1);
    assert_eq!(duplicate.rows[0].key, r#""before""#);
    let suppressed = connection.aggregation("activity", &by_tag).unwrap();
    suppressed.request_cancel();
    assert_eq!(suppressed.run().await, Ok(AggregationOutcome::Cancelled));

    gate(&root, "ordinary").await;
    gate(&root, "arm-catalog").await;
    let job = connection.aggregation("activity", &by_tag).unwrap();
    let control = job.clone();
    let worker = tokio::spawn(async move { job.run().await });
    gate(&root, "active-catalog").await;
    control.request_cancel();
    let stopped = tokio::time::timeout(Duration::from_secs(7), worker)
        .await
        .expect("cancel waited for the delayed catalog response")
        .unwrap();
    assert_eq!(stopped, Ok(AggregationOutcome::Cancelled));
    gate(&root, "stopped-before-pipeline").await;
    for (case, expected) in [
        ("stop", Ok(AggregationOutcome::Cancelled)),
        ("race", Ok(AggregationOutcome::Completed(result.clone()))),
        ("external", Err(DriverError::Server(11601))),
    ] {
        gate(&root, &format!("arm-{case}")).await;
        let job = connection.aggregation("activity", &by_tag).unwrap();
        let control = job.clone();
        let worker = tokio::spawn(async move { job.run().await });
        gate(&root, &format!("active-{case}")).await;
        control.request_cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(10), worker)
            .await
            .expect("original aggregate did not finish within ten seconds")
            .unwrap();
        assert_eq!(outcome, expected, "case {case}");
        gate(&root, &format!("observed-{case}")).await;
    }
    connection.verify().await.unwrap();
    assert_eq!(run(&connection, "activity", &by_tag).await, result);
    connection.close().await.unwrap();
}
