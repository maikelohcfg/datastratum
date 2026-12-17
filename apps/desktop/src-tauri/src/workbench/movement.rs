use super::{EditorSource, State, Workbench};
use crate::{data_movement::endpoints::network_endpoint, workspaces::Workspace};
use datastratum_core::{
    DuckdbSourceKind, MovementEndpoint, MovementEndpointId, MovementEngine, SqliteFileAccess,
};
use datastratum_mysql::Family;

impl Workbench {
    /// List only already opened targets. Selecting a movement endpoint never opens a profile.
    pub(crate) async fn movement_endpoint(
        &self,
        workspace: &Workspace,
    ) -> Option<MovementEndpoint> {
        let state = self.state.lock().await;
        if workspace.is_closing() {
            return None;
        }
        let local = |session_id: &str, name: &str, database: &str, engine, write_blocker| {
            MovementEndpoint {
                id: MovementEndpointId {
                    workspace_id: workspace.key().to_string(),
                    session_id: session_id.into(),
                },
                engine,
                name: name.into(),
                database: database.into(),
                environment: "Local".into(),
                write_blocker,
                setup_binding: None,
            }
        };
        let (engine, target, profiles) = match &*state {
            State::Connected(connection) => {
                let profiles = match &connection.editors.source {
                    EditorSource::Saved(profiles, ..) => Some(profiles.clone()),
                    EditorSource::Launcher(_) => None,
                };
                (
                    MovementEngine::Postgres,
                    connection.target.clone(),
                    profiles,
                )
            }
            // A server-only login can discover databases, but has no catalog
            // for a transfer. Only the selected database session is eligible.
            State::Mysql(connection) if !connection.target.database.is_empty() => {
                let engine = match connection.client.report().family? {
                    Family::Mysql => MovementEngine::Mysql,
                    Family::Mariadb => MovementEngine::Mariadb,
                };
                (
                    engine,
                    connection.target.clone(),
                    Some(connection.profiles.clone()),
                )
            }
            State::SqlServer(connection) => (
                MovementEngine::Sqlserver,
                connection.target.clone(),
                Some(connection.source.profiles.clone()),
            ),
            State::Sqlite(file) => {
                if file.receipt.sample {
                    return None;
                }
                return Some(local(
                    &file.receipt.session_id,
                    &file.receipt.name,
                    "main",
                    MovementEngine::Sqlite,
                    (file.receipt.access == SqliteFileAccess::ReadOnly)
                        .then(|| "The SQLite file was opened read-only.".into()),
                ));
            }
            State::Duckdb(file) => {
                let parquet = file.receipt.kind == DuckdbSourceKind::Parquet;
                return Some(local(
                    &file.receipt.session_id,
                    &file.receipt.name,
                    &file.receipt.database_name,
                    if parquet {
                        MovementEngine::Parquet
                    } else {
                        MovementEngine::Duckdb
                    },
                    if parquet {
                        Some("Parquet is a read-only source.".into())
                    } else {
                        (!file.receipt.writable)
                            .then(|| "The DuckDB file was opened read-only.".into())
                    },
                ));
            }
            _ => return None,
        };
        drop(state);
        Some(network_endpoint(workspace, engine, &target, profiles.as_ref()).await)
    }
}
