use super::{EstimateError, EstimatedPlan};
use datastratum_core::EditorPlanNode;
use serde::Deserialize;
use serde_json::value::RawValue;
use tokio_postgres::{
    Row,
    types::{FromSql, Type},
};

const MAX_BYTES: usize = 256 * 1024;
const MAX_NODES: usize = 256;
const MAX_DEPTH: usize = 32;

struct Json<'a>(&'a [u8]);
impl<'a> FromSql<'a> for Json<'a> {
    fn from_sql(
        _: &Type,
        bytes: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(bytes))
    }
    fn accepts(ty: &Type) -> bool {
        ty == &Type::JSON
    }
}

pub(crate) fn decode_structure(row: &Row) -> Result<EditorPlanNode, EstimateError> {
    let Json(raw) = row.try_get(0).map_err(|_| EstimateError::Structure)?;
    structure(raw)
}

pub(crate) fn decode(row: &Row) -> Result<EstimatedPlan, EstimateError> {
    let Json(raw) = row.try_get(0).map_err(|_| EstimateError::Structure)?;
    let root = structure(raw)?;
    let native_json = std::str::from_utf8(raw)
        .map_err(|_| EstimateError::Structure)?
        .to_owned();
    Ok(EstimatedPlan { root, native_json })
}

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(rename = "Plan", borrow)]
    plan: &'a RawValue,
}

#[derive(Deserialize)]
struct Node<'a> {
    #[serde(rename = "Node Type")]
    node_type: String,
    #[serde(rename = "Operation")]
    operation: Option<String>,
    #[serde(rename = "Relation Name")]
    relation: Option<String>,
    #[serde(rename = "Index Name")]
    index: Option<String>,
    #[serde(rename = "Startup Cost", borrow)]
    startup_cost: &'a RawValue,
    #[serde(rename = "Total Cost", borrow)]
    total_cost: &'a RawValue,
    #[serde(rename = "Plan Rows", borrow)]
    rows: &'a RawValue,
    #[serde(rename = "Plan Width", borrow)]
    width: &'a RawValue,
    #[serde(rename = "Plans", default, borrow)]
    children: Vec<&'a RawValue>,
}

fn structure(bytes: &[u8]) -> Result<EditorPlanNode, EstimateError> {
    if bytes.len() > MAX_BYTES {
        return Err(EstimateError::Limit);
    }
    let [envelope]: [Envelope<'_>; 1] =
        serde_json::from_slice(bytes).map_err(|_| EstimateError::Structure)?;
    let mut remaining = MAX_NODES;
    node(envelope.plan, 1, &mut remaining)
}

fn number(value: &RawValue, integer: bool) -> Result<String, EstimateError> {
    let text = value.get();
    if text.len() > 64
        || !text.parse::<f64>().is_ok_and(|n| n.is_finite() && n >= 0.0)
        || (integer && !text.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(EstimateError::Structure);
    }
    Ok(text.to_owned())
}

fn identifier(label: Option<String>) -> Option<String> {
    label.filter(|text| !text.is_empty() && text.len() <= 63 && !text.chars().any(char::is_control))
}

fn node(
    raw: &RawValue,
    depth: usize,
    remaining: &mut usize,
) -> Result<EditorPlanNode, EstimateError> {
    if depth > MAX_DEPTH || *remaining == 0 {
        return Err(EstimateError::Limit);
    }
    *remaining -= 1;
    let n: Node<'_> = serde_json::from_str(raw.get()).map_err(|_| EstimateError::Structure)?;
    // PostgreSQL 16 uses a fixed vocabulary. In particular, extension-provided
    // custom names, expressions, aliases, filter and index conditions stay here.
    if !matches!(
        n.node_type.as_str(),
        "Result"
            | "ProjectSet"
            | "ModifyTable"
            | "Append"
            | "Merge Append"
            | "Recursive Union"
            | "BitmapAnd"
            | "BitmapOr"
            | "Nested Loop"
            | "Merge Join"
            | "Hash Join"
            | "Seq Scan"
            | "Sample Scan"
            | "Gather"
            | "Gather Merge"
            | "Index Scan"
            | "Index Only Scan"
            | "Bitmap Index Scan"
            | "Bitmap Heap Scan"
            | "Tid Scan"
            | "Tid Range Scan"
            | "Subquery Scan"
            | "Function Scan"
            | "Table Function Scan"
            | "Values Scan"
            | "CTE Scan"
            | "Named Tuplestore Scan"
            | "WorkTable Scan"
            | "Foreign Scan"
            | "Custom Scan"
            | "Materialize"
            | "Memoize"
            | "Sort"
            | "Incremental Sort"
            | "Group"
            | "Aggregate"
            | "WindowAgg"
            | "Unique"
            | "SetOp"
            | "LockRows"
            | "Limit"
            | "Hash"
    ) {
        return Err(EstimateError::Structure);
    }
    if n.children.len() > *remaining {
        return Err(EstimateError::Limit);
    }
    let mut children = Vec::with_capacity(n.children.len());
    for child in n.children {
        children.push(node(child, depth + 1, remaining)?);
    }
    Ok(EditorPlanNode {
        node_type: n.node_type,
        operation: n.operation.filter(|op| {
            matches!(
                op.as_str(),
                "Select" | "Insert" | "Update" | "Delete" | "Merge"
            )
        }),
        relation: identifier(n.relation),
        index: identifier(n.index),
        startup_cost: number(n.startup_cost, false)?,
        total_cost: number(n.total_cost, false)?,
        rows: number(n.rows, true)?,
        width: number(n.width, true)?,
        children,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_remain_exact_and_only_native_structural_fields_escape() {
        let json = br#"[{"Plan":{"Node Type":"Index Scan","Alias":"private alias","Filter":"private literal",
          "Index Cond":"private predicate","Index Name":"safe_index","Startup Cost":19.00,
          "Total Cost":30000000000000000.21,"Plan Rows":9007199254740993,"Plan Width":12}}]"#;
        let plan = structure(json).unwrap();
        assert_eq!(plan.startup_cost, "19.00");
        assert_eq!(plan.total_cost, "30000000000000000.21");
        assert_eq!(plan.rows, "9007199254740993");
        assert_eq!(plan.index.as_deref(), Some("safe_index"));
        assert!(!format!("{plan:?}").contains("private"));
    }

    #[test]
    fn overly_wide_deep_and_large_native_plans_fail_without_partial_output() {
        const LEAF: &str = r#"{"Node Type":"Result","Startup Cost":0.00,"Total Cost":1.00,"Plan Rows":1,"Plan Width":4}"#;
        let parent =
            |children: &str| format!("{},\"Plans\":[{children}]}}", LEAF.trim_end_matches('}'));
        let export = |plan: &str| structure(format!(r#"[{{"Plan":{plan}}}]"#).as_bytes());
        let wide = std::iter::repeat_n(LEAF, MAX_NODES)
            .collect::<Vec<_>>()
            .join(",");
        assert!(matches!(export(&parent(&wide)), Err(EstimateError::Limit)));
        let mut deep = LEAF.to_owned();
        for _ in 1..MAX_DEPTH {
            deep = parent(&deep);
        }
        assert!(export(&deep).is_ok());
        assert!(matches!(export(&parent(&deep)), Err(EstimateError::Limit)));
        assert!(matches!(
            structure(&vec![b' '; MAX_BYTES + 1]),
            Err(EstimateError::Limit)
        ));
    }
}
