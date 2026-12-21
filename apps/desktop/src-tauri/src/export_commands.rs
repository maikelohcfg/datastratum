use crate::{export_picker, workbench::Workbench};
use datastratum_core::{
    ExportCapability, ExportDestination, ExportFormat, ExportJob, ExportPhase, FilterOperator,
    TableQuery, Value,
};
use datastratum_export::{ExportColumn, validate_schema};
use datastratum_export_jobs::{Admission, Destination, Store, now_ms};
use datastratum_postgres::table::Table;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::State;
use uuid::Uuid;

#[cfg(all(test, feature = "fixtures"))]
mod cancellation_fixture;
#[cfg(all(test, feature = "fixtures"))]
mod exit_fixture;

struct Grant {
    catalog: Uuid,
    tab: Uuid,
    format: ExportFormat,
    chosen: Destination,
    created: Instant,
}

/// The destination the native save dialog would grant for a table export.
#[cfg(all(test, feature = "fixtures"))]
pub(crate) fn grant_table_for_test(
    exports: &Exports,
    catalog: Uuid,
    tab: Uuid,
    format: ExportFormat,
    path: &Path,
) -> Uuid {
    let token = Uuid::new_v4();
    exports.grants.lock().unwrap().insert(
        token,
        Grant {
            catalog,
            tab,
            format,
            chosen: Destination::capture(path, format).unwrap(),
            created: Instant::now(),
        },
    );
    token
}

pub struct Exports {
    store: Result<Store, String>,
    grants: Mutex<HashMap<Uuid, Grant>>,
    pub(crate) query_grants: Mutex<HashMap<Uuid, crate::query_export::Grant>>,
    pub(crate) editors: crate::query_export::ExportingEditors,
    // Job history on disk records column names and operators. Filter literals
    // are only shown during the desktop session that started the job.
    scopes: Mutex<VecDeque<(String, String)>>,
    /// Table exports this process is running, with the window that started each.
    /// Closing and quitting ask about them; quitting cancels them.
    running: Arc<Mutex<HashMap<Uuid, String>>>,
}
/// Keeps a table export in `Exports::running` until its worker has recorded its outcome.
struct Running(Arc<Mutex<HashMap<Uuid, String>>>, Uuid);
impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut running) = self.0.lock() {
            running.remove(&self.1);
        }
    }
}
impl Exports {
    pub fn open(directory: &Path) -> Self {
        Self {
            store: Store::open(directory),
            grants: Mutex::default(),
            query_grants: Mutex::default(),
            editors: Default::default(),
            scopes: Mutex::default(),
            running: Arc::default(),
        }
    }
    /// The id and starting window of each running table export.
    pub(crate) fn running_jobs(&self) -> Vec<(Uuid, String)> {
        self.running
            .lock()
            .map(|running| {
                running
                    .iter()
                    .map(|(id, owner)| (*id, owner.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
    /// Quitting: ask every running table export to stop, as Cancel export does, and
    /// wait until their workers have recorded an outcome. Nothing blocks before the
    /// future is polled: the journal writes run on blocking threads. The caller bounds
    /// the wait; what has not ended by then is left to recovery at the next start.
    pub(crate) fn stop_for_exit(&self) -> impl std::future::Future<Output = ()> + Send + use<> {
        let running = Arc::clone(&self.running);
        let store = self.store.as_ref().ok().cloned();
        let jobs: Vec<Uuid> = running
            .lock()
            .map(|running| running.keys().copied().collect())
            .unwrap_or_default();
        async move {
            let Some(store) = store else { return };
            for &job in &jobs {
                let store = store.clone();
                // A refused cancel leaves the export to the recovery at the next start.
                let _ = tokio::task::spawn_blocking(move || store.cancel(job)).await;
            }
            while running
                .lock()
                .is_ok_and(|running| jobs.iter().any(|job| running.contains_key(job)))
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
    pub(crate) fn store(&self) -> Result<&Store, String> {
        self.store.as_ref().map_err(Clone::clone)
    }
    fn display(&self, mut job: ExportJob) -> ExportJob {
        if let Ok(scopes) = self.scopes.lock()
            && let Some((_, scope)) = scopes.iter().find(|(id, _)| id == &job.id)
        {
            job.scope.clone_from(scope);
        }
        job
    }
}

fn id(raw: &str) -> Result<Uuid, String> {
    Uuid::parse_str(raw).map_err(|_| "Invalid export reference.".into())
}

fn columns(table: &Table) -> Vec<ExportColumn> {
    table
        .visible_columns()
        .map(|c| ExportColumn {
            name: c.name.clone(),
            type_oid: c.type_oid,
            type_modifier: c.type_modifier(),
            nullable: c.nullable,
        })
        .collect()
}

#[tauri::command]
pub async fn export_formats(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
) -> Result<Vec<ExportCapability>, String> {
    let source = workbench
        .capture_table_export(id(&session_id)?, id(&tab_id)?)
        .await?;
    let columns = columns(&source.table);
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Export,
        datastratum_core::UsageEngine::Postgresql,
    );
    Ok(ExportFormat::ALL
        .into_iter()
        .map(|format| ExportCapability {
            format,
            reason: validate_schema(format, &columns)
                .err()
                .map(|e| e.to_string()),
        })
        .collect())
}

#[tauri::command]
pub async fn export_pick_destination(
    window: tauri::WebviewWindow,
    workbench: crate::workspaces::Scoped<Workbench>,
    exports: State<'_, Exports>,
    session_id: String,
    tab_id: String,
    format: ExportFormat,
    suggested_name: Option<String>,
) -> Result<Option<ExportDestination>, String> {
    exports.store()?;
    let (catalog, tab) = (id(&session_id)?, id(&tab_id)?);
    let source = workbench.capture_table_export(catalog, tab).await?;
    validate_schema(format, &columns(&source.table)).map_err(|e| e.to_string())?;
    let name = export_picker::filename(suggested_name.as_deref(), &source.table.name, format);
    let Some(path) = export_picker::choose(window, name, format).await? else {
        return Ok(None);
    };
    let chosen = Destination::capture(&path, format)?;
    source.check_revision().await?;
    let display_path = chosen.path().display().to_string();
    let token = Uuid::new_v4();
    let mut grants = exports
        .grants
        .lock()
        .map_err(|_| "Destination choices are unavailable.")?;
    grants.retain(|_, g| g.created.elapsed() < Duration::from_secs(3600));
    if grants.len() >= 128 {
        return Err("Close an unused export setup before choosing another destination.".into());
    }
    grants.insert(
        token,
        Grant {
            catalog,
            tab,
            format,
            chosen,
            created: Instant::now(),
        },
    );
    Ok(Some(ExportDestination {
        token: token.to_string(),
        display_path,
    }))
}

#[tauri::command]
pub async fn export_release_destination(
    exports: State<'_, Exports>,
    token: String,
) -> Result<(), String> {
    exports
        .grants
        .lock()
        .map_err(|_| "Destination choices are unavailable.")?
        .remove(&id(&token)?);
    Ok(())
}

fn scope(table: &Table, query: &TableQuery, show_values: bool) -> String {
    if query.filters.is_empty() {
        return "Entire table".into();
    }
    query
        .filters
        .iter()
        .map(|f| {
            let name = table.column(f.column).map_or("column", |c| c.name.as_str());
            let op = match f.operator {
                FilterOperator::Eq => "=",
                FilterOperator::Ne => "≠",
                FilterOperator::Lt => "<",
                FilterOperator::Le => "≤",
                FilterOperator::Gt => ">",
                FilterOperator::Ge => "≥",
                FilterOperator::Contains => "contains",
                FilterOperator::IsNull => "IS NULL",
                FilterOperator::IsNotNull => "IS NOT NULL",
            };
            let Some(value) = &f.value else {
                return format!("{name} {op}");
            };
            if !show_values {
                return format!("{name} {op} ?");
            }
            let literal = match value {
                Value::Null => "NULL".into(),
                Value::Bool(b) => b.to_string(),
                Value::Bytes(b) | Value::NativeBinary(b) => format!("[{} bytes]", b.len()),
                Value::Text(s)
                | Value::NativeText(s)
                | Value::Decimal(s)
                | Value::Float(s)
                | Value::Int64(s)
                | Value::UInt64(s)
                | Value::Temporal(s)
                | Value::Uuid(s)
                | Value::Json(s) => {
                    let mut text: String = s
                        .chars()
                        .take(48)
                        .flat_map(|c| {
                            if c.is_control()
                                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                            {
                                c.escape_unicode().collect::<Vec<_>>()
                            } else {
                                vec![c]
                            }
                        })
                        .collect();
                    if s.chars().nth(48).is_some() {
                        text.push('…');
                    }
                    text
                }
            };
            format!("{name} {op} {literal}")
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn export_start(
    workbench: crate::workspaces::Scoped<Workbench>,
    exports: State<'_, Exports>,
    session_id: String,
    tab_id: String,
    job_id: String,
    destination_token: String,
    format: ExportFormat,
    query: TableQuery,
    filtered: bool,
) -> Result<ExportJob, String> {
    let (catalog, tab, job, token) = (
        id(&session_id)?,
        id(&tab_id)?,
        id(&job_id)?,
        id(&destination_token)?,
    );
    if filtered == query.filters.is_empty() {
        return Err("The selected scope and filters do not match.".into());
    }
    let signature: [u8; 32] = Sha256::digest(
        serde_json::to_vec(&(
            &session_id,
            &tab_id,
            &destination_token,
            format,
            &query,
            filtered,
        ))
        .map_err(|_| "Invalid export request.")?,
    )
    .into();
    let store = exports.store()?;
    if let Some(prior) = store.replay(job, &signature)? {
        return Ok(exports.display(prior));
    }
    let source = workbench.capture_table_export(catalog, tab).await?;
    source
        .table
        .validate_export_query(&query)
        .map_err(|e| e.to_string())?;
    let columns = columns(&source.table);
    validate_schema(format, &columns).map_err(|e| e.to_string())?;
    let mut grants = exports
        .grants
        .lock()
        .map_err(|_| "Destination choices are unavailable.")?;
    if let Some(prior) = store.replay(job, &signature)? {
        return Ok(exports.display(prior));
    }
    let grant = grants
        .get(&token)
        .filter(|g| {
            g.catalog == catalog
                && g.tab == tab
                && g.format == format
                && g.created.elapsed() < Duration::from_secs(3600)
        })
        .ok_or("Choose the destination again for this table and format.")?;
    let record = ExportJob {
        id: job.to_string(),
        format,
        phase: ExportPhase::Queued,
        connection_id: source.connection.to_string(),
        connection_revision: source.revision,
        database: source.table.database_name().into(),
        schema: source.table.schema.clone(),
        table: source.table.name.clone(),
        role: source.table.role.clone(),
        source_tab_id: tab.to_string(),
        session_id: None,
        scope: scope(&source.table, &query, false),
        destination: grant.chosen.path().display().to_string(),
        rows: "0".into(),
        bytes: None,
        started_at_ms: now_ms(),
        elapsed_ms: 0,
        message: None,
        statement_completed: false,
        transaction: None,
    };
    let permit = workbench.jobs.admit()?;
    let admission = store.admit(job, &signature, record.clone(), grant.chosen.clone())?;
    grants.remove(&token);
    match admission {
        Admission::Existing(prior) => Ok(exports.display(*prior)),
        Admission::New(run) => {
            if filtered && let Ok(mut scopes) = exports.scopes.lock() {
                if scopes.len() >= 200 {
                    scopes.pop_front();
                }
                scopes.push_back((record.id.clone(), scope(&source.table, &query, true)));
            }
            let run = Arc::new(run);
            let owner = workbench.workspace().owner().to_owned();
            if let Ok(mut running) = exports.running.lock() {
                running.insert(job, owner);
            }
            let running = Running(Arc::clone(&exports.running), job);
            tauri::async_runtime::spawn(async move {
                let _permit = permit;
                let _running = running;
                let started = std::time::Instant::now();
                let written =
                    crate::export_worker::write(&run, source, format, columns, query).await;
                use datastratum_core::UsageOutcome;
                let outcome = match &written {
                    Ok(()) => UsageOutcome::Completed,
                    Err(crate::export_worker::Failure::ReadUnconfirmed(_)) => UsageOutcome::Unknown,
                    Err(_) if run.stop_requested().unwrap_or(false) => UsageOutcome::Cancelled,
                    Err(_) => UsageOutcome::Failed,
                };
                crate::usage_statistics::finished(
                    datastratum_core::UsageOperationKind::Export,
                    datastratum_core::UsageEngine::Postgresql,
                    outcome,
                    run.last_written().map(|(rows, _)| rows),
                    started.elapsed(),
                );
                if let Err(reason) = written {
                    let _ = reason.record(&run);
                }
            });
            Ok(exports.display(record))
        }
    }
}

#[tauri::command]
pub async fn export_list(exports: State<'_, Exports>) -> Result<Vec<ExportJob>, String> {
    Ok(exports
        .store()?
        .list()?
        .into_iter()
        .map(|j| exports.display(j))
        .collect())
}
#[tauri::command]
pub async fn export_job(
    exports: State<'_, Exports>,
    job_id: String,
) -> Result<Option<ExportJob>, String> {
    Ok(exports
        .store()?
        .get(id(&job_id)?)?
        .map(|j| exports.display(j)))
}
#[tauri::command]
pub async fn export_cancel(
    exports: State<'_, Exports>,
    job_id: String,
) -> Result<ExportJob, String> {
    Ok(exports.display(exports.store()?.cancel(id(&job_id)?)?))
}
#[tauri::command]
pub async fn export_check(
    exports: State<'_, Exports>,
    job_id: String,
) -> Result<ExportJob, String> {
    let store = exports.store()?.clone();
    let job = id(&job_id)?;
    Ok(exports.display(
        tokio::task::spawn_blocking(move || store.check(job))
            .await
            .map_err(|_| "File verification stopped unexpectedly.")??,
    ))
}
#[tauri::command]
pub async fn export_cleanup(
    exports: State<'_, Exports>,
    job_id: String,
) -> Result<ExportJob, String> {
    let store = exports.store()?.clone();
    let job = id(&job_id)?;
    Ok(exports.display(
        tokio::task::spawn_blocking(move || store.cleanup(job))
            .await
            .map_err(|_| "File cleanup stopped unexpectedly.")??,
    ))
}
