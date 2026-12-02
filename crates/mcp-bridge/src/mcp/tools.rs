use super::denied;
use datastratum_mcp_bridge::{Client, ComparisonTool, Describe, FlushReceipt, QueryTool, RowTool};
use rmcp::model::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io;

pub(super) fn catalog() -> Vec<Tool> {
    fn tool(
        name: &'static str,
        description: &'static str,
        properties: Value,
        required: &[&str],
    ) -> Tool {
        let schema = json!({"type":"object","additionalProperties":false,"required":required,"properties":properties});
        Tool::new(name, description, schema.as_object().unwrap().clone())
    }

    let grant = json!({"type":"string","format":"uuid","description":"Opaque handle returned by list_comparison_grants"});
    vec![
        tool(
            "describe_object",
            "Return the approved column names, PostgreSQL types and nullability.",
            json!({
            "object":{"type":"string","minLength":1,"maxLength":259,"description":"Qualified object name shown in the approved desktop grant"},
            "columns":{"type":"array","minItems":1,"maxItems":3,"uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":63}}}),
            &["object", "columns"],
        ),
        tool(
            "list_comparison_grants",
            "List the opaque comparison grants and permitted operations for this paired session.",
            json!({}),
            &[],
        ),
        tool(
            "compare_schemas",
            "Read the exact reviewed comparison for this grant. Its SHA-256 identity is in the response metadata under io.datastratum/comparison.",
            json!({"grant":grant}),
            &["grant"],
        ),
        tool(
            "propose_migration",
            "Open the corresponding migration proposal for review in DataStratum.",
            json!({
            "grant":grant,"comparison":{"type":"string","pattern":"^[0-9a-f]{64}$","description":"Identity of the comparison received from compare_schemas"}}),
            &["grant", "comparison"],
        ),
        tool(
            "list_row_read_grants",
            "List opaque one-use PostgreSQL row-read grants for this paired session.",
            json!({}),
            &[],
        ),
        tool(
            "execute_read_query",
            "Read the exact PostgreSQL page reviewed on the desktop once. A new page needs another desktop grant.",
            json!({"grant":{"type":"string","format":"uuid","description":"One-use handle returned by list_row_read_grants"}}),
            &["grant"],
        ),
        tool(
            "list_query_grants",
            "List this paired session’s reviewed PostgreSQL estimates and permitted editor handoffs.",
            json!({}),
            &[],
        ),
        tool(
            "explain_query",
            "Receive one reviewed estimate as structural PostgreSQL plan nodes.",
            json!({"grant":{"type":"string","format":"uuid","description":"Opaque handle returned by list_query_grants"}}),
            &["grant"],
        ),
        tool(
            "open_in_editor",
            "After delivery of a reviewed estimate, open the corresponding unsent desktop SQL once if explicitly permitted.",
            json!({"grant":{"type":"string","format":"uuid","description":"Opaque handle returned by list_query_grants"}}),
            &["grant"],
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compare {
    grant: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Propose {
    grant: String,
    comparison: String,
}

pub(super) async fn call(
    client: &mut Client,
    params: CallToolRequestParams,
) -> io::Result<CallToolResponse> {
    let args = Value::Object(params.arguments.unwrap_or_default());
    let row = match params.name.as_ref() {
        "list_row_read_grants" if args.as_object().is_some_and(|a| a.is_empty()) => {
            Some(RowTool::Discover)
        }
        "execute_read_query" => serde_json::from_value::<Compare>(args.clone())
            .ok()
            .map(|v| RowTool::Read { grant: v.grant }),
        _ => None,
    };
    if let Some(op) = row.filter(RowTool::valid) {
        let receipt = match &op {
            RowTool::Read { grant } => Some(FlushReceipt::Row(grant.clone())),
            _ => None,
        };
        return Ok(reviewed_result(client.row(op).await?, receipt));
    }
    let query = match params.name.as_ref() {
        "list_query_grants" if args.as_object().is_some_and(|a| a.is_empty()) => {
            Some(QueryTool::Discover)
        }
        "explain_query" | "open_in_editor" => serde_json::from_value::<Compare>(args.clone())
            .ok()
            .map(|a| {
                if params.name == "explain_query" {
                    QueryTool::Estimate { grant: a.grant }
                } else {
                    QueryTool::Open { grant: a.grant }
                }
            }),
        _ => None,
    };
    if let Some(op) = query.filter(QueryTool::valid) {
        let receipt = match &op {
            QueryTool::Estimate { grant } => Some(FlushReceipt::Estimate(grant.clone())),
            QueryTool::Open { grant } => Some(FlushReceipt::Editor(grant.clone())),
            QueryTool::Discover => None,
        };
        return Ok(reviewed_result(client.query(op).await?, receipt));
    }
    let op = match params.name.as_ref() {
        "list_comparison_grants" if args.as_object().is_some_and(|a| a.is_empty()) => {
            Some(ComparisonTool::Discover)
        }
        "compare_schemas" => serde_json::from_value::<Compare>(args.clone())
            .ok()
            .map(|v| ComparisonTool::Compare { grant: v.grant }),
        "propose_migration" => serde_json::from_value::<Propose>(args.clone())
            .ok()
            .map(|v| ComparisonTool::Propose {
                grant: v.grant,
                comparison: v.comparison,
            }),
        _ => None,
    };
    if let Some(op) = op.filter(ComparisonTool::valid) {
        let compare = matches!(op, ComparisonTool::Compare { .. });
        return Ok(match client.comparison(op).await? {
            Ok(payload) => {
                let mut result = CallToolResult::success(vec![ContentBlock::text(&payload)]);
                if compare {
                    let digest = ring::digest::digest(&ring::digest::SHA256, payload.as_bytes());
                    let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
                    result.meta = Some(MetaObject(
                        json!({"io.datastratum/comparison":hex})
                            .as_object()
                            .unwrap()
                            .clone(),
                    ));
                }
                result.into()
            }
            Err(code) => denied(&code),
        });
    }
    let describe = (params.name == "describe_object")
        .then(|| serde_json::from_value::<Describe>(args).ok())
        .flatten();
    Ok(match client.call(describe).await? {
        Ok(columns) => CallToolResult::success(vec![ContentBlock::text(
            json!({"columns":columns}).to_string(),
        )])
        .into(),
        Err(code) => denied(&code),
    })
}

fn reviewed_result(
    answer: Result<String, String>,
    receipt: Option<FlushReceipt>,
) -> CallToolResponse {
    match answer {
        Ok(payload) => {
            let mut result = CallToolResult::success(vec![ContentBlock::text(payload)]);
            if let Some(receipt) = receipt {
                result.meta = Some(MetaObject(
                    json!({super::receipt::MARKER:receipt})
                        .as_object()
                        .unwrap()
                        .clone(),
                ));
            }
            result.into()
        }
        Err(code) => denied(&code),
    }
}
