//! Structural disclosure and a local SQL draft for one restricted, parameterized window.
use super::{Options, STALE, Session, administration, catalog, diagnostic, observe, quote};
use datastratum_core::EditorPlanNode;
use serde::Serialize;

#[derive(PartialEq, Eq)]
pub struct Estimate {
    pub options: Options,
    pub sql: String,
    pub result_json: String,
    pub node_count: u32,
    after: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Node<'a> {
    depth: u8,
    #[serde(rename = "type")]
    kind: &'a str,
    startup_cost: &'a str,
    total_cost: &'a str,
    rows: &'a str,
    width: &'a str,
}
#[derive(Serialize, Default)]
struct Projection<'a> {
    nodes: Vec<Node<'a>>,
}
const LIMIT: &str = "The complete estimate exceeds 64 nodes, 12 levels or 4 KiB.";
impl<'a> Projection<'a> {
    fn push(&mut self, node: &'a EditorPlanNode, depth: u8) -> Result<(), String> {
        if depth >= 12 || self.nodes.len() >= 64 {
            return Err(LIMIT.into());
        }
        self.nodes.push(Node {
            depth,
            kind: &node.node_type,
            startup_cost: &node.startup_cost,
            total_cost: &node.total_cost,
            rows: &node.rows,
            width: &node.width,
        });
        for child in &node.children {
            self.push(child, depth + 1)?;
        }
        Ok(())
    }

    fn encode(root: &'a EditorPlanNode) -> Result<(String, u32), String> {
        let mut tree = Self::default();
        tree.push(root, 0)?;
        let json = serde_json::to_string(&tree).map_err(|_| LIMIT)?;
        if json.len() > 4096 {
            return Err(LIMIT.into());
        }
        Ok((json, tree.nodes.len() as u32))
    }
}

pub async fn estimate(
    session: &mut Session,
    expected: &administration::Identity,
    schema: &str,
    table: &str,
    columns: &[String],
    after: i64,
) -> Result<Estimate, String> {
    observe(session,expected,schema,table,async |client,scope| {
        let columns=scope.project(columns)?.iter().map(|c|quote(&c.name)).collect::<Vec<_>>().join(", ");
        let key=quote(&scope.key);
        let table=scope.qualified();
        let sql=format!("SELECT {columns}\nFROM ONLY {table}\nWHERE {key} OPERATOR(pg_catalog.>) $1::pg_catalog.int8\nORDER BY {key} ASC\nLIMIT 5;");
        let row=client.query_one(&format!("EXPLAIN (FORMAT JSON) {sql}"), &[&after]).await.map_err(diagnostic)?;
        let root=crate::estimate::tree::decode_structure(&row).map_err(|e|e.to_string())?;
        let (result_json,node_count)=Projection::encode(&root)?;
        if catalog(client,expected,&scope.schema,&scope.table).await? != scope {return Err(STALE.into());}
        Ok(Estimate {options:scope,sql,result_json,node_count,after})
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(children: Vec<EditorPlanNode>) -> EditorPlanNode {
        EditorPlanNode {
            node_type: "Index Scan".into(),
            operation: None,
            relation: Some("private_table".into()),
            index: Some("private_index".into()),
            startup_cost: "0.28".into(),
            total_cost: "1.20".into(),
            rows: "5".into(),
            width: "15".into(),
            children,
        }
    }
    #[test]
    fn external_tree_exposes_only_structural_fields_and_requires_a_complete_bounded_plan() {
        let (json, n) = Projection::encode(&node(Vec::new())).unwrap();
        assert_eq!(n, 1);
        let result: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            result,
            serde_json::json!({"nodes":[{"depth":0,"type":"Index Scan","startupCost":"0.28","totalCost":"1.20","rows":"5","width":"15"}]})
        );
        let mut tree = node(Vec::new());
        for _ in 0..11 {
            tree = node(vec![tree]);
        }
        assert!(Projection::encode(&tree).is_ok());
        assert!(Projection::encode(&node(vec![tree])).is_err());
        assert!(Projection::encode(&node((0..63).map(|_| node(Vec::new())).collect())).is_err());
        let mut flat = Projection::default();
        let leaf = node(Vec::new());
        for _ in 0..64 {
            flat.push(&leaf, 0).unwrap();
        }
        assert!(flat.push(&leaf, 0).is_err());
    }
}
