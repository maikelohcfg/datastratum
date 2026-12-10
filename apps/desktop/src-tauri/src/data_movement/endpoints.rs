use super::adapter::{NativeObjects, Relational};
use crate::{
    sqlserver::SqlServer,
    workspaces::{Workspace, Workspaces},
};
use datastratum_core::{
    DiagramObjectRef, MovementEndpoint, MovementEndpointId, MovementEngine, MovementObjects,
    WorkbenchTarget,
};
use std::sync::Arc;
use uuid::Uuid;

pub(super) enum Endpoint {
    Relational(Arc<dyn Relational>),
    Native(Arc<dyn NativeObjects>),
}

impl Endpoint {
    pub fn info(&self) -> &MovementEndpoint {
        match self {
            Self::Relational(adapter) => adapter.endpoint(),
            Self::Native(adapter) => adapter.endpoint(),
        }
    }

    pub async fn check_current(&self) -> Result<(), String> {
        match self {
            Self::Relational(adapter) => adapter.check_current().await,
            Self::Native(adapter) => adapter.check_current().await,
        }
    }

    pub async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        match self {
            Self::Relational(adapter) => adapter.list(after).await,
            Self::Native(adapter) => adapter.list(after).await,
        }
    }
}

pub(crate) fn network_endpoint(
    workspace: &Workspace,
    engine: MovementEngine,
    target: &WorkbenchTarget,
) -> MovementEndpoint {
    MovementEndpoint {
        id: MovementEndpointId {
            workspace_id: workspace.key().to_string(),
            session_id: target.session_id.clone(),
        },
        engine,
        name: target.connection_name.clone(),
        database: target.database.clone(),
        environment: target.environment.clone(),
        write_blocker: None,
    }
}

async fn describe(workspace: &Workspace) -> Option<MovementEndpoint> {
    if workspace.is_closing() {
        return None;
    }
    if let Some(endpoint) = workspace.workbench.movement_endpoint(workspace).await {
        return Some(endpoint);
    }
    if let Some(endpoint) = workspace.mongo.movement_endpoint(workspace).await {
        return Some(endpoint);
    }
    workspace.workbench.keys.movement_endpoint(workspace).await
}

pub(super) async fn list(
    workspaces: &Workspaces,
    sqlserver: &SqlServer,
    owner: &str,
) -> Vec<MovementEndpoint> {
    let entries = workspaces.entries_for(owner);
    let mut endpoints = entries.first().map_or_else(Vec::new, |workspace| {
        sqlserver.movement_endpoints(owner, &workspace.key().to_string())
    });
    for workspace in entries {
        if let Some(endpoint) = describe(&workspace).await {
            endpoints.push(endpoint);
        }
    }
    endpoints
}

pub(super) async fn open(
    workspaces: &Workspaces,
    sqlserver: &SqlServer,
    owner: &str,
    id: &MovementEndpointId,
) -> Result<Endpoint, String> {
    const STALE: &str = "This movement endpoint is no longer open in the current workbench window.";
    let key = Uuid::parse_str(&id.workspace_id).map_err(|_| STALE)?;
    let session_id = Uuid::parse_str(&id.session_id).map_err(|_| STALE)?;
    let workspace = workspaces
        .get_for(owner, key)
        .filter(|workspace| !workspace.is_closing())
        .ok_or(STALE)?;
    if let Some(endpoint) = describe(&workspace)
        .await
        .filter(|endpoint| &endpoint.id == id)
    {
        use MovementEngine::*;
        let relational = match endpoint.engine {
            Postgres => {
                workspace
                    .workbench
                    .movement_postgres(workspace.clone(), endpoint)
                    .await?
            }
            Mysql | Mariadb => {
                workspace
                    .workbench
                    .movement_mysql(workspace.clone(), endpoint)
                    .await?
            }
            Sqlite => {
                workspace
                    .workbench
                    .movement_sqlite(workspace.clone(), endpoint)
                    .await?
            }
            Duckdb | Parquet => {
                workspace
                    .workbench
                    .movement_duckdb(workspace.clone(), endpoint)
                    .await?
            }
            Mongodb => {
                return workspace
                    .mongo
                    .movement_native(workspace.clone(), endpoint)
                    .await
                    .map(Endpoint::Native);
            }
            Redis | Valkey => {
                return workspace
                    .workbench
                    .keys
                    .movement_native(workspace.clone(), endpoint)
                    .await
                    .map(Endpoint::Native);
            }
            Sqlserver => {
                let source = workspace
                    .workbench
                    .sqlserver_source(session_id, sqlserver)
                    .await?;
                sqlserver
                    .movement_saved_catalog(owner, endpoint, workspace.clone(), source)
                    .await?
            }
        };
        return Ok(Endpoint::Relational(relational));
    }
    if workspaces
        .entries_for(owner)
        .first()
        .is_some_and(|first| first.key() == key)
        && let Some(endpoint) = sqlserver
            .movement_endpoints(owner, &id.workspace_id)
            .into_iter()
            .find(|endpoint| &endpoint.id == id)
    {
        return sqlserver
            .movement_relational(owner, endpoint)
            .await
            .map(Endpoint::Relational);
    }
    Err(STALE.into())
}
