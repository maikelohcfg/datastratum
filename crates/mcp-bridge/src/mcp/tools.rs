use super::denied;
use datastratum_mcp_bridge::{
    CatalogTool, ChangeTool, Client, ComparisonTool, Describe, FlushReceipt, MAX_SQL_TEXT,
    QueryTool, Replacement, RowTool, SqlTool,
};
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
            "With only grant: read the exact PostgreSQL page reviewed on the desktop once. With grant and sql: run one read-only statement under an SQL query grant from list_sql_grants. The database enforces read-only execution natively; results are capped by rows, bytes and time and, unless the grant allows automatic release, wait for the operator's review (poll get_query_result).",
            json!({"grant":{"type":"string","format":"uuid","description":"Handle from list_row_read_grants, or from list_sql_grants when sql is present"},
                   "sql":{"type":"string","minLength":1,"maxLength":MAX_SQL_TEXT,"description":"Exactly one statement without bind parameters (only with an SQL query grant)"}}),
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
            "With only grant: receive one reviewed estimate as structural PostgreSQL plan nodes. With grant and sql: return the engine's estimated plan for one statement under an SQL query grant. The statement is never executed.",
            json!({"grant":{"type":"string","format":"uuid","description":"Handle from list_query_grants, or from list_sql_grants when sql is present"},
                   "sql":{"type":"string","minLength":1,"maxLength":MAX_SQL_TEXT,"description":"Exactly one statement to estimate (only with an SQL query grant)"}}),
            &["grant"],
        ),
        tool(
            "list_sql_grants",
            "List this paired session’s SQL query grants: engine, database role, caps, expiry and release mode.",
            json!({}),
            &[],
        ),
        tool(
            "get_query_result",
            "Read the status of a submitted statement, and its result or failure codes once the operator releases them. A released result is delivered once.",
            json!({"result":{"type":"string","format":"uuid","description":"Handle returned by execute_read_query or explain_query"}}),
            &["result"],
        ),
        tool(
            "open_in_editor",
            "After delivery of a reviewed estimate, open the corresponding unsent desktop SQL once if explicitly permitted.",
            json!({"grant":{"type":"string","format":"uuid","description":"Opaque handle returned by list_query_grants"}}),
            &["grant"],
        ),
        tool(
            "list_change_grants",
            "List the current paired session’s opaque staging proposal scopes.",
            json!({}),
            &[],
        ),
        tool(
            "propose_data_changes",
            "Seal one typed replacement for a cell selected in DataStratum. This tool does not perform a write.",
            json!({"grant":{"type":"string","format":"uuid"},"replacement":{"type":"object","additionalProperties":false,"properties":{"type":{"const":"text"},"value":{"type":"string","maxLength":256,"description":"At most 256 UTF-8 bytes"}},"required":["type","value"]}}),
            &["grant", "replacement"],
        ),
        tool(
            "request_execution",
            "Request a human decision in the desktop for the sealed proposal.",
            json!({"proposal":{"type":"string","format":"uuid"}}),
            &["proposal"],
        ),
        tool(
            "get_approval_status",
            "Read the decision phase for an approval owned by this session.",
            json!({"approval":{"type":"string","format":"uuid"}}),
            &["approval"],
        ),
        tool(
            "get_job_status",
            "Read the coarse status of this session’s approved staging job.",
            json!({"job":{"type":"string","format":"uuid"}}),
            &["job"],
        ),
        tool(
            "list_connections",
            "List opaque connection handles explicitly granted for catalog discovery to this paired session.",
            json!({}),
            &[],
        ),
        tool(
            "get_connection_capabilities",
            "List operations authorized for this catalog handle.",
            json!({"connection":{"type":"string","format":"uuid"}}),
            &["connection"],
        ),
        tool(
            "list_objects",
            "List only the reviewed endpoints of this session’s physical relationship grant.",
            json!({"connection":{"type":"string","format":"uuid"}}),
            &["connection"],
        ),
        tool(
            "get_relationships",
            "Return the exact reviewed physical foreign key and ordered source/target column pairs.",
            json!({"connection":{"type":"string","format":"uuid"}}),
            &["connection"],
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
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ChangeArgs {
        grant: String,
        replacement: Replacement,
    }
    let handle = |name: &str| {
        args.as_object()
            .filter(|a| a.len() == 1)?
            .get(name)?
            .as_str()
            .map(str::to_owned)
    };
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SqlArgs {
        grant: String,
        sql: String,
    }
    let submitted = args.as_object().is_some_and(|a| a.contains_key("sql"));
    let sql = match params.name.as_ref() {
        "list_sql_grants" if args.as_object().is_some_and(|a| a.is_empty()) => {
            Some(SqlTool::Discover)
        }
        "execute_read_query" | "explain_query" if submitted => {
            serde_json::from_value::<SqlArgs>(args.clone())
                .ok()
                .map(|a| {
                    if params.name == "explain_query" {
                        SqlTool::Explain {
                            grant: a.grant,
                            sql: a.sql,
                        }
                    } else {
                        SqlTool::Execute {
                            grant: a.grant,
                            sql: a.sql,
                        }
                    }
                })
        }
        "get_query_result" => handle("result").map(|result| SqlTool::Result { result }),
        _ => None,
    };
    if let Some(op) = sql.filter(SqlTool::valid) {
        let answer = client.sql(op).await?;
        // A released result is spent at dispatch; confirm it after the STDIO flush.
        let receipt = answer.as_ref().ok().and_then(|payload| {
            let v: Value = serde_json::from_str(payload).ok()?;
            (v["status"] == "released")
                .then(|| v["result"].as_str().map(|id| FlushReceipt::Sql(id.into())))
                .flatten()
        });
        return Ok(reviewed_result(answer, receipt));
    }
    if submitted || params.name == "get_query_result" || params.name == "list_sql_grants" {
        return Ok(denied("permission_denied"));
    }
    let catalog = match params.name.as_ref() {
        "list_connections" if args.as_object().is_some_and(|a| a.is_empty()) => {
            Some(CatalogTool::Connections)
        }
        "get_connection_capabilities" => {
            handle("connection").map(|connection| CatalogTool::Capabilities { connection })
        }
        "list_objects" => {
            handle("connection").map(|connection| CatalogTool::Objects { connection })
        }
        "get_relationships" => {
            handle("connection").map(|connection| CatalogTool::Relationships { connection })
        }
        _ => None,
    };
    if let Some(op) = catalog.filter(CatalogTool::valid) {
        return Ok(reviewed_result(client.catalog(op).await?, None));
    }
    let change = match params.name.as_ref() {
        "list_change_grants" if args.as_object().is_some_and(|a| a.is_empty()) => {
            Some(ChangeTool::Discover)
        }
        "propose_data_changes" => {
            serde_json::from_value::<ChangeArgs>(args.clone())
                .ok()
                .map(|a| ChangeTool::Propose {
                    grant: a.grant,
                    replacement: a.replacement,
                })
        }
        "request_execution" => handle("proposal").map(|proposal| ChangeTool::Request { proposal }),
        "get_approval_status" => {
            handle("approval").map(|approval| ChangeTool::Approval { approval })
        }
        "get_job_status" => handle("job").map(|job| ChangeTool::Job { job }),
        _ => None,
    };
    if let Some(op) = change.filter(ChangeTool::valid) {
        return Ok(reviewed_result(client.change(op).await?, None));
    }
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
