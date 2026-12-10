//! Local transfer definitions. Approval, session identity and row evidence belong to runs.
use super::{DataMovement, Result, STALE, batch, endpoints::Endpoint, id, review_request};
use crate::{
    private_state::{Ownership, open_authority_store},
    sqlserver::SqlServer,
    workbench_windows::WindowOwner,
    workspaces::Workspaces,
};
use datastratum_core::{
    DiagramObjectRef, MovementEndpoint, MovementEndpointId, MovementMode, MovementRequest,
    MovementReview, MovementSetupDraft, MovementSetupEndpoint, MovementSetupSummary,
    MovementTableAction, MovementTableRequest,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{path::Path, sync::Mutex};
use tauri::State;
use uuid::Uuid;

const ERROR: &str = "The private saved transfer setups could not be opened or saved.";
const MISSING: &str = "This saved transfer setup is no longer available.";
const ROUTE: &str = "Select the original saved connections and databases or reopen the original local files. The saved setup cannot be redirected to another host or database.";
const APP_ID: u32 = 0x44534d53;
const MAX_SETUPS: u32 = 128;
const MAX_BYTES: u32 = 2 * 1024 * 1024;

pub(super) struct Store {
    db: Mutex<Connection>,
    _owner: Ownership,
}

#[derive(Clone, Serialize, Deserialize)]
struct Baseline {
    selection: MovementTableRequest,
    signatures: [Option<String>; 2],
    match_columns: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Seed {
    source: MovementSetupEndpoint,
    destination: MovementSetupEndpoint,
    source_binding: String,
    destination_binding: String,
    tables: Vec<Baseline>,
}

fn display(endpoint: &MovementEndpoint) -> MovementSetupEndpoint {
    MovementSetupEndpoint {
        engine: endpoint.engine,
        name: endpoint.name.clone(),
        database: endpoint.database.clone(),
        environment: endpoint.environment.clone(),
    }
}

impl Seed {
    pub(super) fn from_review(
        review: &MovementReview,
        state: &batch::State,
        source_binding: String,
        destination_binding: String,
        relational: bool,
    ) -> Option<Self> {
        if review.request.resume_from.is_some() || review.request.mode != MovementMode::Copy {
            return None;
        }
        let tables = review.tables.as_ref()?;
        let tables = tables
            .iter()
            .zip(state.setup_signatures())
            .map(|(table, signatures)| {
                let mut selection = table.table.clone();
                if relational && selection.action == MovementTableAction::Copy {
                    selection.mappings = Some(
                        table
                            .mappings
                            .iter()
                            .map(|row| row.mapping.clone())
                            .collect(),
                    );
                    selection.match_columns =
                        (!table.match_columns.is_empty()).then(|| table.match_columns.clone());
                }
                Baseline {
                    selection,
                    signatures,
                    match_columns: table.match_columns.clone(),
                }
            })
            .collect();
        Some(Self {
            source: display(&review.source),
            destination: display(&review.destination),
            source_binding,
            destination_binding,
            tables,
        })
    }

    pub(super) fn check_routes(&self, source: &Endpoint, destination: &Endpoint) -> Result<()> {
        if source.setup_binding().as_deref() != Some(&self.source_binding)
            || destination.setup_binding().as_deref() != Some(&self.destination_binding)
        {
            return Err(ROUTE.into());
        }
        Ok(())
    }

    fn request(
        &self,
        source: MovementEndpointId,
        destination: MovementEndpointId,
    ) -> MovementRequest {
        MovementRequest {
            mode: MovementMode::Copy,
            source,
            source_objects: self
                .tables
                .iter()
                .map(|table| table.selection.source.clone())
                .collect(),
            destination,
            destination_object: None,
            destination_namespace: None,
            mappings: None,
            tables: Some(
                self.tables
                    .iter()
                    .map(|table| table.selection.clone())
                    .collect(),
            ),
            resume_from: None,
        }
    }

    pub(super) fn mark_changes(
        &self,
        review: &mut MovementReview,
        state: Option<&batch::State>,
    ) -> Vec<DiagramObjectRef> {
        let (Some(tables), Some(state)) = (review.tables.as_mut(), state) else {
            return vec![];
        };
        let mut changed = Vec::new();
        for ((table, saved), current) in tables
            .iter_mut()
            .zip(&self.tables)
            .zip(state.setup_signatures())
        {
            if table.table.action == MovementTableAction::Skip {
                continue;
            }
            for (index, message) in [
                "The source table definition or identity changed since this setup was saved.",
                "The destination table definition or identity changed since this setup was saved.",
            ]
            .into_iter()
            .enumerate()
            {
                // The pair inspector has not read the destination if the source is unavailable.
                if saved.signatures[index] != current[index] && (index == 0 || current[0].is_some())
                {
                    table.issues.push(message.into());
                }
            }
            if table.match_columns != saved.match_columns {
                table
                    .issues
                    .push("The reviewed match key changed since this setup was saved.".into());
            }
            if !table.issues.is_empty() {
                changed.push(table.table.source.clone());
            }
        }
        changed
    }
}

impl Store {
    pub(super) fn open(directory: &Path) -> Result<Self> {
        let (mut db, owner) =
            open_authority_store(&directory.join("movement-setups"), "setups.sqlite")?;
        db.pragma_update(None, "trusted_schema", false)
            .map_err(|_| ERROR)?;
        db.pragma_update(None, "synchronous", "FULL")
            .map_err(|_| ERROR)?;
        let transaction = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ERROR)?;
        let app: u32 = transaction
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .map_err(|_| ERROR)?;
        let version: u32 = transaction
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|_| ERROR)?;
        if (app, version) == (0, 0) {
            let entries: u32 = transaction
                .query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))
                .map_err(|_| ERROR)?;
            if entries != 0 {
                return Err(ERROR.into());
            }
            transaction
                .execute_batch(
                    "CREATE TABLE setup (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL COLLATE NOCASE UNIQUE,
                revision INTEGER NOT NULL,
                summary TEXT NOT NULL,
                definition TEXT NOT NULL
            ) STRICT;",
                )
                .map_err(|_| ERROR)?;
            transaction
                .pragma_update(None, "application_id", APP_ID)
                .map_err(|_| ERROR)?;
            transaction
                .pragma_update(None, "user_version", 1)
                .map_err(|_| ERROR)?;
        } else if (app, version) != (APP_ID, 1) {
            return Err(ERROR.into());
        }
        transaction.commit().map_err(|_| ERROR)?;
        Ok(Self {
            db: Mutex::new(db),
            _owner: owner,
        })
    }

    fn db(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.db.lock().map_err(|_| ERROR.into())
    }

    fn list(&self) -> Result<Vec<MovementSetupSummary>> {
        let db = self.db()?;
        let mut statement = db
            .prepare("SELECT summary FROM setup ORDER BY name,id LIMIT ?1")
            .map_err(|_| ERROR)?;
        statement
            .query_map([MAX_SETUPS], |row| row.get::<_, String>(0))
            .map_err(|_| ERROR)?
            .map(|row| decode(&row.map_err(|_| ERROR)?))
            .collect()
    }

    fn save(
        &self,
        name: &str,
        seed: &Seed,
        replace: Option<(Uuid, u32)>,
    ) -> Result<MovementSetupSummary> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control) {
            return Err("Enter a setup name between 1 and 120 characters.".into());
        }
        let mut summary = MovementSetupSummary {
            id: Uuid::new_v4().to_string(),
            revision: 1,
            name: name.into(),
            source: seed.source.clone(),
            destination: seed.destination.clone(),
            table_count: seed.tables.len() as u32,
        };
        let definition = serde_json::to_string(seed).map_err(|_| ERROR)?;
        if definition.len() > MAX_BYTES as usize {
            return Err("This setup contains too much mapping metadata to save locally.".into());
        }
        let mut db = self.db()?;
        let transaction = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ERROR)?;
        if let Some((id, revision)) = replace {
            let current: Option<String> = transaction.query_row(
                "SELECT definition FROM setup WHERE id=?1 AND revision=?2 AND length(CAST(definition AS BLOB))<=?3",
                params![id.to_string(), revision, MAX_BYTES],
                |row| row.get(0),
            ).optional().map_err(|_| ERROR)?;
            let current: Seed =
                decode(&current.ok_or("This setup changed. Reload it before saving changes.")?)?;
            if (current.source_binding, current.destination_binding)
                != (
                    seed.source_binding.clone(),
                    seed.destination_binding.clone(),
                )
            {
                return Err(ROUTE.into());
            }
            summary.id = id.to_string();
            summary.revision = revision.checked_add(1).ok_or(ERROR)?;
            let updated = transaction.execute(
                "UPDATE OR IGNORE setup SET name=?1,revision=?2,summary=?3,definition=?4 WHERE id=?5 AND revision=?6",
                params![name, summary.revision, serde_json::to_string(&summary).map_err(|_| ERROR)?, definition, summary.id, revision],
            ).map_err(|_| ERROR)?;
            if updated != 1 {
                return Err(
                    "A saved transfer setup already uses this name. Choose another name.".into(),
                );
            }
            transaction.commit().map_err(|_| ERROR)?;
            return Ok(summary);
        }
        let count: u32 = transaction
            .query_row("SELECT count(*) FROM setup", [], |row| row.get(0))
            .map_err(|_| ERROR)?;
        if count >= MAX_SETUPS {
            return Err("Remove a saved transfer setup before saving another.".into());
        }
        let inserted = transaction
            .execute(
                "INSERT INTO setup VALUES (?1,?2,?3,?4,?5) ON CONFLICT(name) DO NOTHING",
                params![
                    summary.id,
                    name,
                    summary.revision,
                    serde_json::to_string(&summary).map_err(|_| ERROR)?,
                    definition
                ],
            )
            .map_err(|_| ERROR)?;
        if inserted == 0 {
            return Err(
                "A saved transfer setup already uses this name. Choose another name.".into(),
            );
        }
        transaction.commit().map_err(|_| ERROR)?;
        Ok(summary)
    }

    fn load(&self, id: Uuid) -> Result<(MovementSetupSummary, Seed)> {
        let (summary, definition): (String, String) = self.db()?.query_row(
            "SELECT summary,definition FROM setup WHERE id=?1 AND length(CAST(definition AS BLOB))<=?2",
            params![id.to_string(), MAX_BYTES],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(|_| ERROR)?.ok_or(MISSING)?;
        Ok((decode(&summary)?, decode(&definition)?))
    }

    fn remove(&self, id: Uuid, revision: u32) -> Result<()> {
        let removed = self
            .db()?
            .execute(
                "DELETE FROM setup WHERE id=?1 AND revision=?2",
                params![id.to_string(), revision],
            )
            .map_err(|_| ERROR)?;
        if removed != 1 {
            return Err(
                "This setup changed or was removed. Reopen saved setups to see the current list."
                    .into(),
            );
        }
        Ok(())
    }
}

fn decode<T: DeserializeOwned>(source: &str) -> Result<T> {
    serde_json::from_str(source).map_err(|_| ERROR.into())
}

#[tauri::command]
pub(crate) fn data_movement_setups_list(
    _owner: WindowOwner,
    movement: State<'_, DataMovement>,
) -> Result<Vec<MovementSetupSummary>> {
    movement.setups()?.list()
}

#[tauri::command]
pub(crate) fn data_movement_setups_save(
    owner: WindowOwner,
    movement: State<'_, DataMovement>,
    review_id: String,
    name: String,
    setup_id: Option<String>,
    setup_revision: Option<u32>,
) -> Result<MovementSetupSummary> {
    let seed = movement
        .pool()?
        .drafts
        .get(&id(&review_id)?)
        .filter(|draft| draft.owner == owner.label() && draft.expires > std::time::Instant::now())
        .ok_or(STALE)?
        .setup
        .clone()
        .ok_or(
            "Review a table transfer from saved connections or open local files before saving.",
        )?;
    let replace = match (setup_id, setup_revision) {
        (Some(setup_id), Some(revision)) => Some((id(&setup_id)?, revision)),
        (None, None) => None,
        _ => return Err("Reload this setup before saving changes.".into()),
    };
    movement.setups()?.save(&name, &seed, replace)
}

#[tauri::command]
pub(crate) async fn data_movement_setups_load(
    owner: WindowOwner,
    workspaces: State<'_, Workspaces>,
    sqlserver: State<'_, SqlServer>,
    movement: State<'_, DataMovement>,
    setup_id: String,
    source: MovementEndpointId,
    destination: MovementEndpointId,
) -> Result<MovementSetupDraft> {
    let (setup, seed) = movement.setups()?.load(id(&setup_id)?)?;
    let (review, changed_tables) = review_request(
        owner.label(),
        &workspaces,
        &sqlserver,
        &movement,
        seed.request(source, destination),
        Some(&seed),
    )
    .await?;
    Ok(MovementSetupDraft {
        setup,
        review,
        changed_tables,
    })
}

#[tauri::command]
pub(crate) fn data_movement_setups_remove(
    _owner: WindowOwner,
    movement: State<'_, DataMovement>,
    setup_id: String,
    setup_revision: u32,
) -> Result<()> {
    movement.setups()?.remove(id(&setup_id)?, setup_revision)
}

#[cfg(test)]
#[test]
fn packaged_workbench_capability_allows_registered_movement_commands() {
    use std::collections::BTreeSet;

    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
    let capability = config["app"]["security"]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|capability| capability["identifier"] == "main-shell")
        .unwrap();
    assert_eq!(
        capability["windows"],
        serde_json::json!(["main", "workbench-*"])
    );
    let permissions: BTreeSet<_> = capability["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .filter(|permission| permission.starts_with("allow-data-movement-"))
        .map(str::to_owned)
        .collect();
    let registered: BTreeSet<_> = include_str!("../../build.rs")
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"')?.strip_suffix("\","))
        .filter(|command| command.starts_with("data_movement_"))
        .map(|command| format!("allow-{}", command.replace('_', "-")))
        .collect();
    let handlers: BTreeSet<_> = include_str!("../main.rs")
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("data_movement::")?
                .strip_suffix(',')
        })
        .filter_map(|path| path.rsplit("::").next())
        .filter(|command| command.starts_with("data_movement_"))
        .map(|command| format!("allow-{}", command.replace('_', "-")))
        .collect();
    assert!(registered.contains("allow-data-movement-review"));
    assert_eq!(registered, handlers);
    assert_eq!(permissions, registered);
}

#[cfg(test)]
#[test]
fn saved_setup_store_reopens_without_connection_sessions() {
    use datastratum_core::{MovementColumnMapping, MovementEngine, MovementWriteMode};

    let directory = tempfile::tempdir().unwrap();
    let endpoint = MovementSetupEndpoint {
        engine: MovementEngine::Sqlite,
        name: "Fixture".into(),
        database: "main".into(),
        environment: "Local".into(),
    };
    let seed = Seed {
        source: endpoint.clone(),
        destination: endpoint,
        source_binding: "fixture-source".into(),
        destination_binding: "fixture-destination".into(),
        tables: vec![Baseline {
            selection: MovementTableRequest {
                source: DiagramObjectRef::new("main", "orders"),
                destination: Some(DiagramObjectRef::new("main", "orders_copy")),
                action: MovementTableAction::Copy,
                mappings: Some(vec![MovementColumnMapping {
                    source: "id".into(),
                    destination: "id".into(),
                }]),
                write_mode: MovementWriteMode::Upsert,
                match_columns: Some(vec!["id".into()]),
            },
            signatures: [
                Some("source-definition".into()),
                Some("destination-definition".into()),
            ],
            match_columns: vec!["id".into()],
        }],
    };
    let saved = Store::open(directory.path())
        .unwrap()
        .save("Refresh orders", &seed, None)
        .unwrap();
    let reopened = Store::open(directory.path()).unwrap();
    assert_eq!(reopened.list().unwrap(), vec![saved.clone()]);
    let (_, restored) = reopened.load(id(&saved.id).unwrap()).unwrap();
    assert_eq!(restored.tables[0].selection, seed.tables[0].selection);
    assert_eq!(restored.tables[0].signatures, seed.tables[0].signatures);
    assert_eq!(restored.source_binding, seed.source_binding);
    reopened
        .remove(id(&saved.id).unwrap(), saved.revision)
        .unwrap();
    drop(reopened);
    assert!(
        Store::open(directory.path())
            .unwrap()
            .list()
            .unwrap()
            .is_empty()
    );
}
