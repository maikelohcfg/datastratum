//! Native metadata reads for an exact open workspace. This module builds data for local
//! review. The caller owns authorization, expiry, publication and its final binding check.

use crate::{profiles::Profiles, workspaces::Workspaces};
use datastratum_core::{McpAccessObject, WorkbenchTarget};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

mod binding;
mod databases;
mod handoff;
mod read;

pub(crate) use binding::bind;
pub(crate) use databases::{DatabaseInventory, bind_server, is_system_database};

pub(crate) const STALE: &str = "The selected database session changed. Review its access again.";
const INVALID: &str = "This metadata request is invalid for the selected database.";
const DENIED: &str = "This object is outside the reviewed metadata scope.";
const UNSUPPORTED: &str = "This operation is unavailable on the selected database engine.";
const MAX_ITEMS: u16 = 25;
const MAX_BYTES: usize = 16 * 1024;

#[derive(Clone)]
pub(crate) struct CatalogBinding {
    pub(crate) engine: String,
    pub(crate) workspace: Uuid,
    pub(crate) session: String,
    pub(crate) connection_id: String,
    pub(crate) revision: u32,
    pub(crate) name: String,
    pub(crate) database: String,
    pub(crate) environment: String,
    pub(crate) role: String,
    owner: String,
    authority: Option<String>,
    // Clones share the exact observation of this particular live binding.
    origin: Arc<std::sync::OnceLock<[u8; 32]>>,
    source: Source,
    server: Option<Arc<databases::ServerOrigin>>,
    member: Option<databases::DatabaseIdentity>,
}

#[derive(Clone)]
enum Source {
    Postgres(WorkbenchTarget, Profiles),
    Mysql(
        WorkbenchTarget,
        Profiles,
        datastratum_mysql::Report,
        datastratum_mysql::CatalogAuthority,
    ),
    SqlServer(super::sqlserver::SavedSqlServer),
    Sqlite(Arc<std::sync::Mutex<datastratum_sqlite::Session>>),
    Mongo(WorkbenchTarget, Profiles, Uuid),
    Key(
        WorkbenchTarget,
        Profiles,
        datastratum_keyvalue::CatalogKeyspace,
    ),
}

pub(crate) enum CatalogRequest {
    ListObjects {
        namespace: String,
        after: Option<String>,
        limit: u16,
    },
    SearchSchema {
        namespace: String,
        query: String,
        after: Option<String>,
        limit: u16,
    },
    DescribeObject {
        object: McpAccessObject,
        after: Option<String>,
        limit: u16,
    },
    GetIndexes {
        object: McpAccessObject,
        after: Option<String>,
        limit: u16,
    },
    GetRelationships {
        object: McpAccessObject,
        after: Option<String>,
        limit: u16,
    },
    GetTableStatistics {
        object: McpAccessObject,
    },
    GetObjectDdl {
        object: McpAccessObject,
        after: Option<String>,
        limit: u16,
    },
    GetIndexUsage {
        object: McpAccessObject,
        after: Option<String>,
        limit: u16,
    },
    GetTableHealth {
        object: McpAccessObject,
    },
    GetActiveQueries {
        limit: u16,
    },
    GetLockWaits {
        limit: u16,
    },
}

impl CatalogRequest {
    pub(crate) fn operation(&self) -> &'static str {
        match self {
            Self::ListObjects { .. } => "list_objects",
            Self::SearchSchema { .. } => "search_schema",
            Self::DescribeObject { .. } => "describe_object",
            Self::GetIndexes { .. } => "get_indexes",
            Self::GetRelationships { .. } => "get_relationships",
            Self::GetTableStatistics { .. } => "get_table_statistics",
            Self::GetObjectDdl { .. } => "get_object_ddl",
            Self::GetIndexUsage { .. } => "get_index_usage",
            Self::GetTableHealth { .. } => "get_table_health",
            Self::GetActiveQueries { .. } => "get_active_queries",
            Self::GetLockWaits { .. } => "get_lock_waits",
        }
    }
}

impl CatalogBinding {
    pub(crate) fn belongs_to(&self, window: &str) -> bool {
        self.owner == window
    }

    pub(crate) async fn read(
        &self,
        workspaces: &Workspaces,
        allowed: Option<&[McpAccessObject]>,
        request: CatalogRequest,
    ) -> Result<Value, String> {
        self.check(workspaces).await?;
        let value = read::observe(self, workspaces, allowed, request).await?;
        self.check(workspaces).await?;
        if serde_json::to_vec(&value).map_err(|_| INVALID)?.len() > MAX_BYTES {
            return Err("The metadata page exceeds its byte budget. Use a smaller page.".into());
        }
        Ok(value)
    }
}
