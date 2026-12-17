use super::denied;
use datastratum_mcp_bridge::{
    AssistantTool, CatalogTool, ChangeTool, Client, ComparisonTool, Describe, FlushReceipt,
    QueryTool, Replacement, RowTool, SqlTool,
};
use rmcp::model::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io;

mod catalog;

pub(super) fn catalog() -> Vec<Tool> {
    catalog::catalog()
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SqlDiscoveryArgs {
    after: Option<String>,
    limit: Option<u16>,
}

pub(super) async fn call(
    client: &mut Client,
    params: CallToolRequestParams,
) -> io::Result<CallToolResponse> {
    let args = Value::Object(params.arguments.unwrap_or_default());
    if params.name == "list_sql_grants" {
        let request = if args.as_object().is_some_and(|args| args.is_empty()) {
            Some(SqlTool::Discover)
        } else {
            serde_json::from_value::<SqlDiscoveryArgs>(args)
                .ok()
                .map(|page| SqlTool::DiscoverPage {
                    after: page.after,
                    limit: page.limit,
                })
        };
        let Some(request) = request.filter(SqlTool::valid) else {
            return Ok(denied("invalid_arguments"));
        };
        return Ok(structured_result(client.sql(request).await?));
    }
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
    if submitted && matches!(params.name.as_ref(), "execute_read_query" | "explain_query")
        || params.name == "get_query_result"
    {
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
        return Ok(structured_result(client.catalog(op).await?));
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
    let name = params.name.as_ref();
    if let Ok(op) = serde_json::from_value::<AssistantTool>(json!({(name): args.clone()}))
        && op.valid()
    {
        return Ok(structured_result(client.assistant(op).await?));
    }
    if catalog::assistant_arguments(name, &args) {
        return Ok(denied("invalid_arguments"));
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

fn structured_result(answer: Result<String, String>) -> CallToolResponse {
    match answer {
        Ok(payload) => {
            let Ok(data @ Value::Object(_)) = serde_json::from_str(&payload) else {
                return denied("invalid_response");
            };
            let mut result = CallToolResult::success(vec![ContentBlock::text(payload)]);
            result.structured_content = Some(data);
            result.into()
        }
        Err(code) => denied(&code),
    }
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
