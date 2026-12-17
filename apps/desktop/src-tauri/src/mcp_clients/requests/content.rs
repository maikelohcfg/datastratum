use super::{INVALID, Result, access::Share};
use crate::{workbench::ai_catalog::CatalogRequest, workspaces::Workspaces};
use datastratum_core::McpAccessObject;
use datastratum_mcp_bridge::{AssistantTool, MAX_SQL_TEXT, ObjectRef};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Eq, PartialEq, Serialize)]
pub(super) struct Content {
    pub object: Option<McpAccessObject>,
    pub sql: Option<String>,
    pub reason: String,
    /// A structural observation, kept in native memory and part of the review digest.
    pub(super) proof: Vec<Value>,
}

pub(super) async fn prepare(
    workspaces: &Workspaces,
    share: &Share,
    tool: &AssistantTool,
) -> Result<Content> {
    use AssistantTool::*;
    if !tool.valid()
        || !share
            .view
            .operations
            .iter()
            .any(|operation| operation == tool.name())
    {
        return Err(INVALID.into());
    }
    let engine = share.binding.engine.as_str();
    let allowed = share.view.options.objects.as_deref();
    match tool {
        OpenInEditor(draft) | ProposeMigration(draft) | ProposeDataChanges(draft) => {
            if allowed.is_some()
                || !relational(engine)
                || !draft_text(&draft.sql, MAX_SQL_TEXT)
                || !draft_text(&draft.reason, 1024)
            {
                return Err(INVALID.into());
            }
            Ok(Content {
                object: None,
                sql: Some(draft.sql.clone()),
                reason: draft.reason.clone(),
                proof: Vec::new(),
            })
        }
        OpenTable(request) => {
            let object = selected(&request.object, allowed)?;
            let permitted = if engine == "mongodb" {
                object.kind == "collection"
            } else {
                relational(engine) && matches!(object.kind.as_str(), "table" | "view")
            };
            if !permitted {
                return Err(INVALID.into());
            }
            let proof = describe(workspaces, share, &object, None, 1).await?;
            Ok(Content {
                object: Some(object),
                sql: None,
                reason: "Open the exact object in Table Data.".into(),
                proof: vec![proof],
            })
        }
        OpenDiagram { object, .. } => {
            let object = object
                .as_ref()
                .map(|object| selected(object, allowed))
                .transpose()?;
            if object.is_none() && allowed.is_some() {
                return Err(INVALID.into());
            }
            let kind = match engine {
                "mongodb" => "collection",
                "redis" | "valkey" => "keyspace",
                _ if relational(engine) => "table",
                _ => return Err(INVALID.into()),
            };
            let proof = if let Some(object) = &object {
                if object.kind != kind {
                    return Err(INVALID.into());
                }
                vec![describe(workspaces, share, object, None, 1).await?]
            } else {
                Vec::new()
            };
            Ok(Content {
                object,
                sql: None,
                reason: "Open the live diagram for the selected database.".into(),
                proof,
            })
        }
        ProposeIndex {
            object,
            name,
            columns,
            reason,
            ..
        } => {
            let object = selected(object, allowed)?;
            if !relational(engine) || object.kind != "table" || !draft_text(reason, 1024) {
                return Err(INVALID.into());
            }
            let sql = index_sql(engine, &object, name, columns)?;
            let proof = index_columns(workspaces, share, &object, columns).await?;
            Ok(Content {
                object: Some(object),
                sql: Some(sql),
                reason: reason.clone(),
                proof,
            })
        }
        _ => Err(INVALID.into()),
    }
}

fn draft_text(text: &str, limit: usize) -> bool {
    !text.trim().is_empty()
        && text.len() <= limit
        && !text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
}

fn label(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

fn selected(reference: &ObjectRef, allowed: Option<&[McpAccessObject]>) -> Result<McpAccessObject> {
    if !label(&reference.namespace) || !label(&reference.name) {
        return Err(INVALID.into());
    }
    let object = McpAccessObject {
        namespace: reference.namespace.clone(),
        name: reference.name.clone(),
        kind: reference.kind.clone(),
    };
    if allowed.is_some_and(|items| !items.contains(&object)) {
        return Err(INVALID.into());
    }
    Ok(object)
}

fn relational(engine: &str) -> bool {
    matches!(
        engine,
        "postgresql" | "mysql" | "mariadb" | "sqlite" | "sqlserver"
    )
}

async fn describe(
    workspaces: &Workspaces,
    share: &Share,
    object: &McpAccessObject,
    after: Option<String>,
    limit: u16,
) -> Result<Value> {
    share
        .binding
        .read(
            workspaces,
            share.view.options.objects.as_deref(),
            CatalogRequest::DescribeObject {
                object: object.clone(),
                after,
                limit,
            },
        )
        .await
}

async fn index_columns(
    workspaces: &Workspaces,
    share: &Share,
    object: &McpAccessObject,
    columns: &[String],
) -> Result<Vec<Value>> {
    let mut descriptions = vec![None; columns.len()];
    let mut after = None;
    for _ in 0..64 {
        let page = describe(workspaces, share, object, after.clone(), 25).await?;
        for item in page["items"].as_array().ok_or(INVALID)? {
            if let Some(position) = columns.iter().position(|name| item["name"] == *name) {
                if descriptions[position].is_some()
                    || !plain_index_column(&share.binding.engine, item)
                {
                    return Err(INVALID.into());
                }
                descriptions[position] = Some(item.clone());
            }
        }
        if descriptions.iter().all(Option::is_some) {
            return Ok(descriptions.into_iter().flatten().collect());
        }
        let next = page["nextAfter"].as_str().ok_or(INVALID)?.to_owned();
        if after.as_deref() == Some(next.as_str()) {
            return Err(INVALID.into());
        }
        after = Some(next);
    }
    Err(INVALID.into())
}

fn plain_index_column(engine: &str, column: &Value) -> bool {
    let Some(native) = column["nativeType"].as_str() else {
        return false;
    };
    let base = native
        .split(['(', ' '])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match engine {
        "postgresql" => !matches!(base.as_str(), "" | "json" | "xml"),
        "mysql" | "mariadb" => !matches!(
            base.as_str(),
            "" | "blob"
                | "tinyblob"
                | "mediumblob"
                | "longblob"
                | "text"
                | "tinytext"
                | "mediumtext"
                | "longtext"
                | "json"
                | "geometry"
                | "geometrycollection"
                | "linestring"
                | "multilinestring"
                | "multipoint"
                | "multipolygon"
                | "point"
                | "polygon"
        ),
        "sqlserver" => {
            column["maxLength"].as_i64() != Some(-1)
                && !matches!(
                    base.as_str(),
                    "" | "image" | "text" | "ntext" | "xml" | "geography" | "geometry"
                )
        }
        "sqlite" => true,
        _ => false,
    }
}

fn quote_identifier(engine: &str, name: &str) -> Result<String> {
    if !label(name) {
        return Err(INVALID.into());
    }
    let size = match engine {
        "postgresql" => name.len() <= 63,
        "mysql" | "mariadb" => name.chars().count() <= 64,
        "sqlserver" => name.encode_utf16().count() <= 128,
        "sqlite" => true,
        _ => false,
    };
    if !size {
        return Err(INVALID.into());
    }
    Ok(match engine {
        "mysql" | "mariadb" => format!("`{}`", name.replace('`', "``")),
        "sqlserver" => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    })
}

fn index_sql(
    engine: &str,
    object: &McpAccessObject,
    name: &str,
    columns: &[String],
) -> Result<String> {
    if !(1..=8).contains(&columns.len())
        || columns
            .iter()
            .enumerate()
            .any(|(i, name)| columns[..i].contains(name))
    {
        return Err(INVALID.into());
    }
    let schema = quote_identifier(engine, &object.namespace)?;
    let target = quote_identifier(engine, &object.name)?;
    let index = quote_identifier(engine, name)?;
    let columns = columns
        .iter()
        .map(|name| quote_identifier(engine, name))
        .collect::<Result<Vec<_>>>()?
        .join(", ");
    // SQLite infers the table's schema from the qualified index name.
    if engine == "sqlite" {
        Ok(format!(
            "CREATE INDEX {schema}.{index} ON {target} ({columns});"
        ))
    } else {
        Ok(format!(
            "CREATE INDEX {index} ON {schema}.{target} ({columns});"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn generates_dialect_index_drafts_with_quoted_identifiers() {
        let table = McpAccessObject {
            namespace: "sales".into(),
            name: "Order Item".into(),
            kind: "table".into(),
        };
        let columns = vec!["a\"b".into(), "x]; malicious --".into()];
        assert_eq!(
            index_sql("postgresql", &table, "idx", &columns).unwrap(),
            "CREATE INDEX \"idx\" ON \"sales\".\"Order Item\" (\"a\"\"b\", \"x]; malicious --\");"
        );
        assert_eq!(
            index_sql("sqlserver", &table, "index]name", &columns).unwrap(),
            "CREATE INDEX [index]]name] ON [sales].[Order Item] ([a\"b], [x]]; malicious --]);"
        );
        assert_eq!(
            index_sql("sqlite", &table, "idx", &columns).unwrap(),
            "CREATE INDEX \"sales\".\"idx\" ON \"Order Item\" (\"a\"\"b\", \"x]; malicious --\");"
        );
        assert_eq!(
            index_sql("mariadb", &table, "in`dex", &["v".into()]).unwrap(),
            "CREATE INDEX `in``dex` ON `sales`.`Order Item` (`v`);"
        );
        assert!(index_sql("mysql", &table, "idx", &["a".into(), "a".into()]).is_err());
        assert!(index_sql("postgresql", &table, &"é".repeat(32), &columns).is_err());
    }

    #[test]
    fn index_columns_require_native_types_and_scope_is_case_exact() {
        assert!(!plain_index_column(
            "mysql",
            &json!({"nativeType":"longtext"})
        ));
        assert!(!plain_index_column(
            "sqlserver",
            &json!({"nativeType":"nvarchar","maxLength":-1})
        ));
        assert!(!plain_index_column("postgresql", &json!({"name":"raw"})));
        assert!(plain_index_column("sqlite", &json!({"nativeType":""})));
        let object = ObjectRef {
            namespace: "main".into(),
            name: "order".into(),
            kind: "table".into(),
        };
        let approved = [McpAccessObject {
            namespace: "main".into(),
            name: "Order".into(),
            kind: "table".into(),
        }];
        assert!(selected(&object, Some(&approved)).is_err());
        assert!(!draft_text("SELECT 1\u{1b}", MAX_SQL_TEXT));
        assert!(draft_text("SELECT 1\n", MAX_SQL_TEXT));
    }
}
