use datastratum_sql_text::{Error, Scope, plan, plan_estimate};

#[test]
fn only_one_validated_command_reaches_the_fixed_explain() {
    let text = ";; /* 💾 */ SELECT :a::int, '$9;EXPLAIN', $8::int; ; -- trailer";
    let caret = text.find("SELECT").unwrap() as u32 - 2;
    let statement = plan_estimate(text, caret, caret, Scope::Statement).unwrap();
    assert_eq!(statement.parameters(), [":a", "$8"]);
    assert_eq!(
        statement.estimate_sql(),
        Some("EXPLAIN (ANALYZE FALSE, FORMAT JSON) SELECT $1::int, '$9;EXPLAIN', $2::int")
    );
    assert!(
        plan("SELECT 1", 0, 0, Scope::Statement).unwrap()[0]
            .estimate_sql()
            .is_none()
    );
    assert!(matches!(
        plan_estimate("SELECT 1", 0, 0, Scope::All),
        Err(Error::EstimateScope)
    ));
    let two = "SELECT 1; DELETE FROM t";
    assert!(matches!(
        plan_estimate(two, 0, two.len() as u32, Scope::Selection),
        Err(Error::EstimateScope)
    ));
}

#[test]
fn select_into_clauses_are_distinct_from_identifier_and_dml_roles_at_every_depth() {
    for allowed in [
        "SELECT 1 AS into",
        "SELECT x.into FROM (VALUES (1)) AS x(\"into\")",
        "WITH ins AS (INSERT INTO t VALUES (1) RETURNING id) SELECT id FROM ins",
        "WITH q AS (SELECT 1 AS id) INSERT INTO t SELECT id FROM q",
        "VALUES (1)",
        "MERGE INTO a USING b ON a.id=b.id WHEN MATCHED THEN UPDATE SET val=b.val",
    ] {
        assert!(
            plan_estimate(allowed, 0, 0, Scope::Statement).is_ok(),
            "{allowed}"
        );
    }
    for denied in [
        "SELECT 1 INTO hidden",
        "WITH q AS (SELECT 1 INTO hidden) SELECT 1",
        "SELECT (SELECT a INTO hidden FROM t)",
        "INSERT INTO t SELECT 1 INTO hidden",
        "WITH i AS (INSERT INTO t VALUES (1) RETURNING id) SELECT id INTO hidden FROM i",
        "EXPLAIN (ANALYZE TRUE) SELECT 1",
        "ANALYZE t",
        "CREATE TABLE t AS SELECT 1",
        "PREPARE p AS SELECT 1",
        "EXECUTE p",
        "CALL f()",
        "BEGIN",
        "COPY t TO STDOUT",
    ] {
        assert!(
            plan_estimate(denied, 0, 0, Scope::Statement).is_err(),
            "{denied}"
        );
    }
}
