use super::{
    CatalogBinding, CatalogRequest, DENIED, INVALID, MAX_ITEMS, STALE, Source, UNSUPPORTED,
    Workspaces,
};
use datastratum_core::McpAccessObject;
use serde_json::{Value, json};
use std::time::Duration;

mod network;
mod sqlite;

const DISCOVERY: &[&str] = &["list_objects", "search_schema", "describe_object"];
const RELATIONAL: &[&str] = &[
    "get_indexes",
    "get_relationships",
    "get_table_statistics",
    "get_object_ddl",
];

impl CatalogBinding {
    pub(crate) fn operations(&self) -> Vec<String> {
        let additional: &[&str] = match self.engine.as_str() {
            "postgresql" | "sqlserver" => &[
                "get_index_usage",
                "get_active_queries",
                "get_lock_waits",
                "get_table_health",
            ],
            "mysql" | "mariadb" => &[
                "get_index_usage",
                "get_active_queries",
                "get_lock_waits",
                "get_table_health",
            ],
            "sqlite" => &[],
            "mongodb" => &["get_indexes", "get_table_statistics"],
            "redis" | "valkey" => &["get_table_statistics"],
            _ => return Vec::new(),
        };
        let structural = match self.engine.as_str() {
            "postgresql" | "mysql" | "mariadb" | "sqlserver" | "sqlite" => RELATIONAL,
            _ => &[],
        };
        DISCOVERY
            .iter()
            .chain(structural)
            .chain(additional)
            .filter(|&&name| name != "get_active_queries" || !matches!(&self.source, Source::Mysql(target, ..) if self.database != target.database))
            .map(|name| (*name).to_owned())
            .collect()
    }

    fn default_namespace(&self) -> &str {
        match &self.source {
            Source::Postgres(target, _) if self.member.is_none() && !target.schema.is_empty() => {
                &target.schema
            }
            Source::Postgres(..) => "public",
            Source::SqlServer(_) => "dbo",
            _ => &self.database,
        }
    }
}

pub(super) async fn observe(
    binding: &CatalogBinding,
    workspaces: &Workspaces,
    allowed: Option<&[McpAccessObject]>,
    request: CatalogRequest,
) -> Result<Value, String> {
    if !binding
        .operations()
        .iter()
        .any(|operation| operation == request.operation())
    {
        return Err(UNSUPPORTED.into());
    }
    let query = Query::new(binding, allowed, request)?;
    tokio::time::timeout(Duration::from_secs(12), async {
        match &binding.source {
            Source::Sqlite(file) => {
                let file = file.clone();
                tokio::task::spawn_blocking(move || {
                    let mut read = file.lock().map_err(|_| STALE)?.open_ai_catalog().map_err(|err| err.to_string())?;
                    let result = sqlite::observe(&mut read, query);
                    let closed = read.close().map_err(|err| err.to_string());
                    result.and_then(|value| closed.map(|()| value))
                }).await.map_err(|_| "The SQLite metadata worker stopped.")?
            }
            Source::Key(_, _, keyspace) => {
                let member;
                let keyspace = if let Some(super::databases::DatabaseIdentity::Key(index)) = &binding.member {
                    member = keyspace.for_database(*index).map_err(|err| err.to_string())?;
                    if query.op != Op::Statistics {
                        member.confirm().await.map_err(|err| err.to_string())?;
                    }
                    &member
                } else { keyspace };
                let database = keyspace.database().to_string();
                let object = object(&database, "Keyspace", "keyspace");
                match query.op {
                    Op::List => {
                        let selected = query.selects(&object, true);
                        objects(if selected {vec![object]} else {vec![]}, false, query.limit)
                    }
                    Op::Describe | Op::Statistics => {
                        query.matches(&object)?;
                        if query.op == Op::Describe {
                            Ok(json!({"object": object, "dataModel": "key-value", "containsKeySamples": false}))
                        } else {
                            let count = keyspace.count().await.map_err(|err| err.to_string())?;
                            Ok(json!({"object":object, "source":"DBSIZE", "keyCount":count.to_string(), "exactAtRead":true}))
                        }
                    }
                    _ => Err(UNSUPPORTED.into()),
                }
            }
            _ => network::observe(binding, workspaces, query).await,
        }
    }).await.map_err(|_| "The native metadata read reached its time limit.".to_owned())?
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Op {
    List,
    Describe,
    Indexes,
    Relationships,
    Statistics,
    Ddl,
    Usage,
    Health,
    Active,
    Locks,
}

struct Query {
    op: Op,
    namespace: String,
    object: Option<McpAccessObject>,
    search: String,
    after: Option<String>,
    limit: usize,
    allowed: Option<Vec<McpAccessObject>>,
}

impl Query {
    fn new(
        binding: &CatalogBinding,
        allowed: Option<&[McpAccessObject]>,
        request: CatalogRequest,
    ) -> Result<Self, String> {
        use CatalogRequest::*;
        let mut object = None;
        let mut search = String::new();
        let mut namespace = String::new();
        let mut after = None;
        let mut limit = MAX_ITEMS;
        let name = request.operation();
        let op = match request {
            ListObjects {
                namespace: schema,
                after: cursor,
                limit: size,
            } => {
                namespace = schema;
                after = cursor;
                limit = size;
                Op::List
            }
            SearchSchema {
                namespace: schema,
                query,
                after: cursor,
                limit: size,
            } => {
                namespace = schema;
                search = query;
                after = cursor;
                limit = size;
                Op::List
            }
            DescribeObject {
                object: subject,
                after: cursor,
                limit: size,
            }
            | GetObjectDdl {
                object: subject,
                after: cursor,
                limit: size,
            }
            | GetIndexes {
                object: subject,
                after: cursor,
                limit: size,
            }
            | GetRelationships {
                object: subject,
                after: cursor,
                limit: size,
            }
            | GetIndexUsage {
                object: subject,
                after: cursor,
                limit: size,
            } => {
                object = Some(subject);
                after = cursor;
                limit = size;
                match name {
                    "describe_object" => Op::Describe,
                    "get_object_ddl" => Op::Ddl,
                    "get_indexes" => Op::Indexes,
                    "get_relationships" => Op::Relationships,
                    _ => Op::Usage,
                }
            }
            GetTableStatistics { object: subject } => {
                object = Some(subject);
                Op::Statistics
            }
            GetTableHealth { object: subject } => {
                object = Some(subject);
                Op::Health
            }
            GetActiveQueries { limit: size } => {
                limit = size;
                Op::Active
            }
            GetLockWaits { limit: size } => {
                limit = size;
                Op::Locks
            }
        };
        if let Some(subject) = &object {
            if !valid_object(subject) || !allowed.is_none_or(|objects| objects.contains(subject)) {
                return Err(DENIED.into());
            }
            namespace.clone_from(&subject.namespace);
        }
        if namespace.is_empty() {
            namespace = binding.default_namespace().to_owned();
        }
        let restricted_namespace = !matches!(binding.engine.as_str(), "postgresql" | "sqlserver");
        if !valid_name(&namespace)
            || restricted_namespace && namespace != binding.default_namespace()
            || !(1..=MAX_ITEMS).contains(&limit)
            || search.len() > 256
            || search.chars().any(char::is_control)
            || after.as_ref().is_some_and(|value| !valid_name(value))
            || allowed.is_some_and(|objects| {
                objects.len() > 128 || objects.iter().any(|item| !valid_object(item))
            })
        {
            return Err(INVALID.into());
        }
        Ok(Self {
            op,
            namespace,
            object,
            search,
            after,
            limit: usize::from(limit),
            allowed: allowed.map(<[McpAccessObject]>::to_vec),
        })
    }

    fn subject(&self) -> Result<&McpAccessObject, String> {
        self.object.as_ref().ok_or_else(|| INVALID.into())
    }

    fn matches(&self, current: &McpAccessObject) -> Result<(), String> {
        (self.subject()? == current)
            .then_some(())
            .ok_or_else(|| STALE.into())
    }

    fn selects(&self, object: &McpAccessObject, cursor: bool) -> bool {
        object.namespace == self.namespace
            && self
                .allowed
                .as_ref()
                .is_none_or(|allowed| allowed.contains(object))
            && (self.search.is_empty()
                || object
                    .name
                    .to_lowercase()
                    .contains(&self.search.to_lowercase()))
            && (!cursor || self.after.as_ref().is_none_or(|after| &object.name > after))
    }

    fn scoped_objects(&self) -> Option<Vec<McpAccessObject>> {
        let allowed = self.allowed.as_ref()?;
        let mut objects: Vec<_> = allowed
            .iter()
            .filter(|object| self.selects(object, true))
            .cloned()
            .collect();
        objects.sort_unstable_by(|left, right| {
            left.name.cmp(&right.name).then(left.kind.cmp(&right.kind))
        });
        objects.dedup();
        objects.truncate(self.limit + 1);
        Some(objects)
    }

    fn relationships(&self, mut items: Vec<Value>) -> Result<Value, String> {
        if let Some(allowed) = &self.allowed {
            items.retain(|edge| {
                ["from", "to"].into_iter().all(|end| {
                    let object = &edge[end];
                    allowed.iter().any(|candidate| {
                        object["schema"] == candidate.namespace
                            && object["name"] == candidate.name
                            && object["kind"] == candidate.kind
                    })
                })
            });
        }
        self.offset_page(items)
    }

    fn offset(&self) -> Result<usize, String> {
        self.after.as_deref().map_or(Ok(0), |value| {
            value
                .parse::<usize>()
                .ok()
                .filter(|offset| *offset <= 1600)
                .ok_or_else(|| INVALID.into())
        })
    }

    fn offset_page(&self, items: Vec<Value>) -> Result<Value, String> {
        let offset = self.offset()?;
        let more = items.len() > offset + self.limit;
        let items: Vec<_> = items.into_iter().skip(offset).take(self.limit).collect();
        Ok(page(
            items,
            more.then(|| (offset + self.limit).to_string()),
            more,
        ))
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 512 && !name.chars().any(char::is_control)
}

fn valid_object(object: &McpAccessObject) -> bool {
    valid_name(&object.namespace)
        && valid_name(&object.name)
        && matches!(
            object.kind.as_str(),
            "table" | "view" | "collection" | "keyspace"
        )
}

fn object(namespace: &str, name: &str, kind: &str) -> McpAccessObject {
    McpAccessObject {
        namespace: namespace.into(),
        name: name.into(),
        kind: kind.into(),
    }
}

fn objects(
    mut items: Vec<McpAccessObject>,
    native_more: bool,
    limit: usize,
) -> Result<Value, String> {
    if items.iter().any(|item| !valid_object(item)) {
        return Err(INVALID.into());
    }
    let more = native_more || items.len() > limit;
    items.truncate(limit);
    let next = if more {
        items.last().map(|item| item.name.clone())
    } else {
        None
    };
    Ok(json!({"items":items,"nextAfter":next,"truncated":more}))
}

fn page(items: Vec<Value>, next: Option<String>, truncated: bool) -> Value {
    json!({"items":items,"nextAfter":next,"truncated":truncated})
}

fn definition(object: &McpAccessObject, columns: Value) -> Value {
    json!({
        "object": object, "format": "structural_definition", "columns": columns,
        "omitted": ["default values", "comments", "view or generated bodies", "index and constraint expressions", "engine options"],
    })
}
