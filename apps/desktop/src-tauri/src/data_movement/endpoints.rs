use super::adapter::{NativeObjects, Relational};
use crate::{
    profiles::Profiles,
    sqlserver::SqlServer,
    workspaces::{Workspace, Workspaces},
};
use datastratum_core::{
    DiagramObjectRef, MovementEndpoint, MovementEndpointId, MovementEngine, MovementObjects,
    WorkbenchTarget,
};
use sha2::{Digest, Sha256};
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

    pub fn setup_binding(&self) -> Option<String> {
        if let Self::Relational(adapter) = self
            && let Some(file) = adapter.local_file_identity()
        {
            let scope = serde_json::to_vec(&(self.info().engine, &self.info().database, file))
                .expect("plain values serialize");
            return Some(format!("file:{:x}", Sha256::digest(scope)));
        }
        self.info().setup_binding.clone()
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

pub(crate) async fn network_endpoint(
    workspace: &Workspace,
    engine: MovementEngine,
    target: &WorkbenchTarget,
    profiles: Option<&Profiles>,
) -> MovementEndpoint {
    let setup_binding = setup_route(engine, target, profiles).await;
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
        setup_binding,
    }
}

async fn setup_route(
    engine: MovementEngine,
    target: &WorkbenchTarget,
    profiles: Option<&Profiles>,
) -> Option<String> {
    if target.environment_launched {
        return None;
    }
    let id = Uuid::parse_str(&target.connection_id).ok()?;
    let (revision, fields, host_key, _) = profiles?
        .run(move |registry| registry.migration_profile(id))
        .await
        .ok()?;
    if revision != target.connection_revision || fields.ssh.is_some() != host_key.is_some() {
        return None;
    }
    let host = datastratum_profiles::canonical_host(&fields.host)?;
    let scope = serde_json::to_vec(&(
        engine,
        id,
        host,
        fields.port,
        &target.database,
        fields.ssh,
        host_key,
    ))
    .expect("plain values serialize");
    Some(format!("profile:{:x}", Sha256::digest(scope)))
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
