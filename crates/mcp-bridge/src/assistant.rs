//! Requests for database-scoped shares. These identities are opaque handles and
//! exact catalog names. This protocol cannot approve an operation, connect to a
//! server, give a client a role, read a file, or submit SQL for execution.
use super::{MAX_SQL_TEXT, valid_grant};
use serde::{Deserialize, Serialize};

/// More room than the original one-column disclosures, still bounded well
/// below the authenticated session frame limit.
pub const MAX_ASSISTANT_RESPONSE: usize = 32 * 1024;
pub const MAX_PAGE: u16 = 25;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectRef {
    pub namespace: String,
    pub name: String,
    pub kind: String,
}

fn component(value: &str, max: usize) -> bool {
    value.len() <= max && !value.contains('\0')
}
fn present(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && component(value, max)
}

impl ObjectRef {
    pub fn valid(&self) -> bool {
        component(&self.namespace, 512) && present(&self.name, 1024) && present(&self.kind, 64)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectPage {
    pub connection: String,
    pub object: ObjectRef,
    pub after: Option<String>,
    pub limit: Option<u16>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectRequest {
    pub connection: String,
    pub object: ObjectRef,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftRequest {
    pub connection: String,
    /// Untrusted text for desktop review. Never routed to an execution service.
    pub sql: String,
    pub reason: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AssistantTool {
    GetSessionContext {
        after: Option<String>,
        limit: Option<u16>,
    },
    ListDatabases {
        connection: Option<String>,
        after: Option<String>,
        limit: Option<u16>,
    },
    ListObjects {
        connection: String,
        namespace: Option<String>,
        after: Option<String>,
        limit: Option<u16>,
    },
    SearchSchema {
        connection: String,
        namespace: Option<String>,
        query: String,
        after: Option<String>,
        limit: Option<u16>,
    },
    DescribeObject(ObjectPage),
    GetIndexes(ObjectPage),
    GetRelationships(ObjectPage),
    GetTableStatistics(ObjectRequest),
    GetObjectDdl(ObjectPage),
    GetIndexUsage(ObjectPage),
    GetTableHealth(ObjectRequest),
    GetActiveQueries {
        connection: String,
        limit: Option<u16>,
    },
    GetLockWaits {
        connection: String,
        limit: Option<u16>,
    },
    CompareSchemas {
        connection: String,
        reference: String,
        namespace: Option<String>,
        #[serde(rename = "referenceNamespace")]
        reference_namespace: Option<String>,
        object: Option<ObjectRef>,
    },
    OpenTable(ObjectRequest),
    OpenDiagram {
        connection: String,
        object: Option<ObjectRef>,
    },
    OpenInEditor(DraftRequest),
    ProposeMigration(DraftRequest),
    ProposeDataChanges(DraftRequest),
    ProposeIndex {
        connection: String,
        object: ObjectRef,
        name: String,
        columns: Vec<String>,
        reason: String,
    },
}

impl AssistantTool {
    pub fn name(&self) -> &'static str {
        use AssistantTool::*;
        match self {
            GetSessionContext { .. } => "get_session_context",
            ListDatabases { .. } => "list_databases",
            ListObjects { .. } => "list_objects",
            SearchSchema { .. } => "search_schema",
            DescribeObject(_) => "describe_object",
            GetIndexes(_) => "get_indexes",
            GetRelationships(_) => "get_relationships",
            GetTableStatistics(_) => "get_table_statistics",
            GetObjectDdl(_) => "get_object_ddl",
            GetIndexUsage(_) => "get_index_usage",
            GetTableHealth(_) => "get_table_health",
            GetActiveQueries { .. } => "get_active_queries",
            GetLockWaits { .. } => "get_lock_waits",
            CompareSchemas { .. } => "compare_schemas",
            OpenTable(_) => "open_table",
            OpenDiagram { .. } => "open_diagram",
            OpenInEditor(_) => "open_in_editor",
            ProposeMigration(_) => "propose_migration",
            ProposeDataChanges(_) => "propose_data_changes",
            ProposeIndex { .. } => "propose_index",
        }
    }

    pub fn connection(&self) -> Option<&str> {
        use AssistantTool::*;
        Some(match self {
            GetSessionContext { .. } => return None,
            ListDatabases { connection, .. } => return connection.as_deref(),
            ListObjects { connection, .. }
            | SearchSchema { connection, .. }
            | GetActiveQueries { connection, .. }
            | GetLockWaits { connection, .. }
            | CompareSchemas { connection, .. }
            | OpenDiagram { connection, .. }
            | ProposeIndex { connection, .. } => connection,
            DescribeObject(p) | GetObjectDdl(p) | GetIndexes(p) | GetRelationships(p)
            | GetIndexUsage(p) => &p.connection,
            GetTableStatistics(o) | GetTableHealth(o) | OpenTable(o) => &o.connection,
            OpenInEditor(d) | ProposeMigration(d) | ProposeDataChanges(d) => &d.connection,
        })
    }

    pub fn valid(&self) -> bool {
        use AssistantTool::*;
        let page = |after: &Option<String>, limit: &Option<u16>| {
            after.as_ref().is_none_or(|a| present(a, 4096))
                && limit.is_none_or(|n| (1..=MAX_PAGE).contains(&n))
        };
        let namespace_ok = |n: &Option<String>| n.as_ref().is_none_or(|s| component(s, 512));
        if !self.connection().is_none_or(valid_grant) {
            return false;
        }
        match self {
            GetSessionContext { after, limit } | ListDatabases { after, limit, .. } => {
                after.as_deref().is_none_or(valid_grant) && page(after, limit)
            }
            ListObjects {
                namespace,
                after,
                limit,
                ..
            } => namespace_ok(namespace) && page(after, limit),
            SearchSchema {
                namespace,
                query,
                after,
                limit,
                ..
            } => present(query, 256) && namespace_ok(namespace) && page(after, limit),
            DescribeObject(p) | GetObjectDdl(p) | GetIndexes(p) | GetRelationships(p)
            | GetIndexUsage(p) => p.object.valid() && page(&p.after, &p.limit),
            GetTableStatistics(o) | GetTableHealth(o) | OpenTable(o) => o.object.valid(),
            GetActiveQueries { limit, .. } | GetLockWaits { limit, .. } => page(&None, limit),
            CompareSchemas {
                connection,
                reference,
                namespace,
                reference_namespace,
                object,
            } => {
                valid_grant(reference)
                    && reference != connection
                    && namespace_ok(namespace)
                    && namespace_ok(reference_namespace)
                    && object.as_ref().is_none_or(ObjectRef::valid)
            }
            OpenDiagram { object, .. } => object.as_ref().is_none_or(ObjectRef::valid),
            OpenInEditor(d) | ProposeMigration(d) | ProposeDataChanges(d) => {
                present(&d.sql, MAX_SQL_TEXT) && present(&d.reason, 1024)
            }
            ProposeIndex {
                object,
                name,
                columns,
                reason,
                ..
            } => {
                object.valid()
                    && present(name, 128)
                    && (1..=8).contains(&columns.len())
                    && columns
                        .iter()
                        .enumerate()
                        .all(|(i, c)| present(c, 256) && !columns[..i].contains(c))
                    && present(reason, 1024)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_target_override_or_self_approval() {
        let handle = "01112222-3333-4444-8555-666677778888";
        let parse = |v| serde_json::from_value::<AssistantTool>(v).is_ok_and(|t| t.valid());
        assert!(parse(json!({"get_session_context":{}})));
        assert!(parse(
            json!({"get_session_context":{"after":handle,"limit":1}})
        ));
        assert!(!parse(json!({"get_session_context":{"after":"other"}})));
        assert!(!parse(json!({"list_databases":{"limit":26}})));
        assert!(!parse(json!({"list_databases":{"after":"0"}})));
        assert!(parse(json!({"list_objects":{"connection":handle}})));
        assert!(!parse(json!({"get_session_context":{"client":"someone"}})));
        assert!(!parse(
            json!({"list_objects":{"connection":handle,"database":"other"}})
        ));
        assert!(!parse(
            json!({"list_objects":{"connection":handle,"limit":0}})
        ));
        assert!(!parse(
            json!({"list_objects":{"connection":handle,"limit":26}})
        ));
        assert!(!parse(
            json!({"propose_migration":{"connection":handle,"sql":"select 1","reason":"test","approve":true}})
        ));
        assert!(!parse(
            json!({"open_in_editor":{"connection":handle,"sql":" ".repeat(16385),"reason":"test"}})
        ));
    }
}
