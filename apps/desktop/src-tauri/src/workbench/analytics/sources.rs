use super::{ErrorKind, Local, Result, Workbench, error, local, stale, unavailable};
use crate::{
    export_picker,
    profiles::Profiles,
    workbench::{duckdb_sources::native, sqlite_files::display_name},
};
use datastratum_core::{
    AnalyticsReview, AnalyticsSelection, DuckdbSourceKind as Kind, DuckdbSourceTable,
};
use datastratum_duckdb::{self as driver, Session, Table};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) struct Picked {
    pub(super) source: Session,
    selection: AnalyticsSelection,
    tables: HashMap<String, Table>,
    pub(super) review: Option<(AnalyticsReview, Option<Table>)>,
}

impl Local {
    pub(crate) fn begin_picker(&mut self, kind: Kind) -> Result<Uuid> {
        self.ready()?;
        if self.snapshot.datasets.iter().any(|d| d.kind == kind) {
            return Err(error(
                ErrorKind::Invalid,
                "This input has already been copied.",
            ));
        }
        Ok(self.bump_picker())
    }
    fn capture(
        &mut self,
        path: &Path,
        private: &Path,
        kind: Kind,
        generation: Uuid,
    ) -> Result<AnalyticsSelection> {
        self.ready()?;
        if generation != self.picker_generation {
            return Err(stale());
        }
        self.bump_picker();
        // Dropping a duplicate descriptor for the same file after open may release process-wide locks.
        self.picked = None;
        let private = std::path::absolute(private).map_err(|_| unavailable())?;
        let grant = driver::Selection::capture(path, &private, kind).map_err(native)?;
        let selected = grant.path();
        let source_name = display_name(selected.file_name().ok_or_else(stale)?);
        let selected_path = display_name(selected.as_os_str());
        let source = grant.open().map_err(native)?;
        let mut tables = HashMap::new();
        let options = source
            .tables()
            .iter()
            .map(|table| {
                let table_id = Uuid::new_v4().to_string();
                tables.insert(table_id.clone(), table.clone());
                DuckdbSourceTable {
                    table_id,
                    name: table.name.clone(),
                }
            })
            .collect();
        let selection = AnalyticsSelection {
            selection_id: Uuid::new_v4().to_string(),
            kind,
            name: source_name,
            path: selected_path,
            tables: options,
            tables_limited: source.tables_limited(),
        };
        self.picked = Some(Picked {
            selection: selection.clone(),
            source,
            tables,
            review: None,
        });
        Ok(selection)
    }
    fn review(&mut self, selection_id: &str, table_id: Option<&str>) -> Result<AnalyticsReview> {
        self.ready()?;
        let picked = self
            .picked
            .as_mut()
            .filter(|p| p.selection.selection_id == selection_id)
            .ok_or_else(stale)?;
        picked.review = None;
        let table = match (picked.selection.kind, table_id) {
            (Kind::Database, Some(id)) => Some(picked.tables.get(id).ok_or_else(stale)?.clone()),
            (Kind::Parquet, None) => None,
            _ => return Err(stale()),
        };
        let columns = match picked.source.analytics_columns(table.as_ref()) {
            Ok(v) => v,
            Err(e) => {
                if matches!(
                    e.kind,
                    driver::Kind::Changed
                        | driver::Kind::Stale
                        | driver::Kind::Missing
                        | driver::Kind::Protected
                ) {
                    self.picked = None;
                }
                return Err(native(e));
            }
        };
        let schema_matches = self.snapshot.definition.as_ref().is_none_or(|d| {
            d.inputs
                .iter()
                .any(|input| input.kind == picked.selection.kind && input.columns == columns)
        });
        // Metadata only: a missing estimate never blocks a copy, which still stops at the budget.
        let size = picked
            .source
            .analytics_size(table.as_ref())
            .unwrap_or_default();
        let available = self
            .native
            .as_ref()
            .and_then(|w| w.space())
            .map(|s| s.available());
        let fits = size
            .bytes
            .zip(available)
            .is_none_or(|(needed, left)| needed <= left);
        let review = AnalyticsReview {
            estimated_rows: size.rows.map(|n| n.to_string()),
            needed_bytes: size.bytes.map(|n| n.to_string()),
            available_bytes: available.map(|n| n.to_string()),
            fits,
            review_id: Uuid::new_v4().to_string(),
            selection_id: selection_id.into(),
            kind: picked.selection.kind,
            name: picked.selection.name.clone(),
            path: picked.selection.path.clone(),
            table: table.as_ref().map(|t| t.name.clone()),
            columns,
            schema_matches,
        };
        picked.review = Some((review.clone(), table));
        Ok(review)
    }
}

impl Workbench {
    pub(crate) async fn analytics_picker(&self, id: &str, kind: Kind) -> Result<Uuid> {
        let mut state = self.state.lock().await;
        let active = local(&mut state, id)?;
        active.settle(false).await;
        active.begin_picker(kind)
    }
    pub(crate) async fn capture_analytics(
        &self,
        id: String,
        kind: Kind,
        stamp: Uuid,
        path: PathBuf,
        private: PathBuf,
    ) -> Result<AnalyticsSelection> {
        let mut state = self.state.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            local(&mut state, &id)?.capture(&path, &private, kind, stamp)
        })
        .await
        .map_err(|_| unavailable())?
    }
}

#[tauri::command]
pub(crate) async fn analytics_select(
    window: tauri::WebviewWindow,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    workspace_id: String,
    kind: Kind,
) -> Result<Option<AnalyticsSelection>> {
    let _action = profiles.actions.lock().await;
    let stamp = workbench.analytics_picker(&workspace_id, kind).await?;
    let Some(path) = export_picker::choose_duckdb(window, kind)
        .await
        .map_err(|msg| error(ErrorKind::Unavailable, &msg))?
    else {
        return Ok(None);
    };
    workbench
        .capture_analytics(workspace_id, kind, stamp, path, profiles.directory())
        .await
        .map(Some)
}

#[tauri::command]
pub(crate) async fn analytics_review(
    workbench: crate::workspaces::Scoped<Workbench>,
    workspace_id: String,
    selection_id: String,
    table_id: Option<String>,
) -> Result<AnalyticsReview> {
    let mut state = workbench.state.clone().lock_owned().await;
    tokio::task::spawn_blocking(move || {
        local(&mut state, &workspace_id)?.review(&selection_id, table_id.as_deref())
    })
    .await
    .map_err(|_| unavailable())?
}

#[tauri::command]
pub(crate) async fn analytics_release(
    workbench: crate::workspaces::Scoped<Workbench>,
    workspace_id: String,
    selection_id: String,
) -> Result<()> {
    let mut state = workbench.state.lock().await;
    let active = local(&mut state, &workspace_id)?;
    if active
        .picked
        .as_ref()
        .is_some_and(|p| p.selection.selection_id == selection_id)
    {
        active.picked = None;
        active.bump_picker();
    }
    Ok(())
}
