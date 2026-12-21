//! Offline ER commands share the comparison reader's format and fingerprint validation.
use super::{Kind, Result, Snapshots, comparison, error, identifier, storage, store, uuid};
use datastratum_application::physical_er;
use datastratum_core::{
    ErDetail, ErPage, SnapshotContent, SnapshotDefinitionsPage, SnapshotSection,
};
use rusqlite::Connection;
use uuid::Uuid;

pub(super) struct Cached {
    id: Uuid,
    external_changes: i64,
    local_changes: u64,
    fingerprint: String,
    content: SnapshotContent,
}

impl Snapshots {
    async fn with_er_capture<T: Send + 'static>(
        &self,
        snapshot_id: String,
        fingerprint: String,
        project: impl FnOnce(&SnapshotContent, &Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let id = uuid(&snapshot_id)?;
        if fingerprint.len() != 64 || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(error(Kind::Invalid, "Invalid snapshot fingerprint."));
        }
        let cache = self.diagram.clone();
        self.local()?
            .call(move |db| {
                let tx = db.transaction().map_err(|_| storage())?;
                let external_changes = tx
                    .pragma_query_value(None, "data_version", |r| r.get(0))
                    .map_err(|_| storage())?;
                let local_changes = tx.total_changes();
                let mut cache = cache.lock().map_err(|_| storage())?;
                if let Some(hit) = cache.as_ref().filter(|hit| {
                    hit.id == id
                        && hit.external_changes == external_changes
                        && hit.local_changes == local_changes
                        && hit.fingerprint == fingerprint
                }) {
                    return project(&hit.content, &tx);
                }
                *cache = None;
                let receipt = comparison::read_receipt(&tx, id)?;
                if receipt.fingerprint != fingerprint {
                    return Err(error(
                        Kind::Stale,
                        "The saved capture no longer matches this diagram. Reopen its receipt.",
                    ));
                }
                let content = comparison::read_content(&tx, &receipt)?;
                let hit = cache.insert(Cached {
                    id,
                    fingerprint,
                    external_changes,
                    local_changes,
                    content,
                });
                project(&hit.content, &tx)
            })
            .await
    }
}

#[tauri::command]
pub(crate) async fn snapshot_er_page(
    snapshots: tauri::State<'_, Snapshots>,
    snapshot_id: String,
    fingerprint: String,
    focus: Option<String>,
    filter: String,
    offset: u32,
) -> Result<ErPage> {
    if let Some(table) = focus.as_deref() {
        identifier(table)?;
    }
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Diagram,
        datastratum_core::UsageEngine::Postgresql,
    );
    snapshots
        .with_er_capture(
            snapshot_id.clone(),
            fingerprint.clone(),
            move |content, _| {
                physical_er::page(
                    &snapshot_id,
                    &fingerprint,
                    content,
                    focus.as_deref(),
                    &filter,
                    offset,
                )
                .map_err(|s| error(Kind::Invalid, s))
            },
        )
        .await
}

#[tauri::command]
pub(crate) async fn snapshot_er_detail(
    snapshots: tauri::State<'_, Snapshots>,
    snapshot_id: String,
    fingerprint: String,
    focus: String,
    source: String,
    name: String,
) -> Result<ErDetail> {
    for value in [&focus, &source, &name] {
        identifier(value)?;
    }
    snapshots
        .with_er_capture(
            snapshot_id.clone(),
            fingerprint.clone(),
            move |content, _| {
                physical_er::detail(&snapshot_id, &fingerprint, content, &focus, &source, &name)
                    .map_err(|s| error(Kind::Invalid, s))
            },
        )
        .await
}

#[tauri::command]
pub(crate) async fn snapshot_er_columns(
    snapshots: tauri::State<'_, Snapshots>,
    snapshot_id: String,
    fingerprint: String,
    table: String,
    offset: u32,
) -> Result<SnapshotDefinitionsPage> {
    identifier(&table)?;
    let id = uuid(&snapshot_id)?;
    snapshots
        .with_er_capture(snapshot_id, fingerprint, move |content, db| {
            if !content.tables.iter().any(|t| t.name == table) {
                return Err(error(
                    Kind::Invalid,
                    "This table is outside the saved capture.",
                ));
            }
            store::definitions(db, id, table, SnapshotSection::Columns, offset)
        })
        .await
}
