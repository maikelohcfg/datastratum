use super::*;

#[test]
fn names_are_bounded_in_bytes_and_safe_to_display() {
    assert!(visible_identifier("order \"details\""));
    assert!(visible_identifier(&"a".repeat(63)));
    assert!(!visible_identifier(""));
    assert!(!visible_identifier(&"é".repeat(32)));
    assert!(!visible_identifier("customer\norders"));
    assert!(!visible_identifier("customer\u{202e}orders"));
}

#[test]
fn projection_limits_size_and_drops_native_plan_labels() {
    let child = EditorPlanNode {
        node_type: "Seq Scan".into(),
        operation: None,
        relation: Some("undisclosed_relation".into()),
        index: Some("undisclosed_index".into()),
        startup_cost: "0.00".into(),
        total_cost: "2.92".into(),
        rows: "5".into(),
        width: "8".into(),
        children: vec![],
    };
    let mut node = child.clone();
    node.children = vec![child.clone(); 63];
    let mut result = Vec::new();
    project(&node, 0, &mut result).unwrap();
    assert_eq!(result.len(), 64);
    assert_eq!(result[1].depth, 1);
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains("undisclosed")
    );
    node.children.push(child);
    assert!(project(&node, 0, &mut Vec::new()).is_err());
    assert!(project(&node, 16, &mut Vec::new()).is_err());
}
