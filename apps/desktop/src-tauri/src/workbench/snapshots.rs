//! Scoped, read-only PostgreSQL capture jobs and their immutable local observations.
pub(crate) mod apply;
pub(crate) mod comparison;
pub(crate) use comparison::external;
pub(crate) mod designer;
mod lease;
pub(crate) mod physical_er;
mod store;
#[cfg(test)]
mod tests;

use super::{State, Workbench, editors::EditorSource};
use datastratum_activity::Action;
use datastratum_application::{Activity, read_activity::ReadActivity};
use datastratum_core::{
    OperationState, SnapshotDefinitionsPage, SnapshotErrorInfo as Error, SnapshotErrorKind as Kind,
    SnapshotJob, SnapshotPhase as Phase, SnapshotReceipt, SnapshotReceiptPage, SnapshotSection,
    SnapshotTablesPage, WorkbenchTarget,
};
use datastratum_postgres::{
    TransactionStatus,
    snapshot::{self, CapturedSchema, SnapshotError},
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;
fn error(kind: Kind, message: &str) -> Error {
    Error {
        kind,
        message: message.into(),
        sqlstate: None,
    }
}
fn stale() -> Error {
    error(
        Kind::Stale,
        "The capture source or request changed. Open the current connection to capture again.",
    )
}
fn storage() -> Error {
    error(
        Kind::Storage,
        "The local schema snapshot store could not be read or saved.",
    )
}
fn interrupted() -> Error {
    error(Kind::Interrupted, "The schema capture was interrupted.")
}
fn limit() -> Error {
    error(
        Kind::Limit,
        "The schema snapshot exceeds the supported capture or page limits.",
    )
}
fn uuid(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value)
        .ok()
        .filter(|id| id.to_string() == value)
        .ok_or_else(|| error(Kind::Invalid, "Invalid snapshot or session identifier."))
}
fn identifier(s: &str) -> Result<()> {
    if !s.is_empty() && s.len() <= 63 && !s.contains('\0') {
        Ok(())
    } else {
        Err(error(Kind::Invalid, "Invalid catalog identifier."))
    }
}

struct Source {
    target: WorkbenchTarget,
    origin: snapshot::CatalogOrigin,
    connector: EditorSource,
    catalog: super::state_cell::StateCell,
    activity: Activity,
}

impl Source {
    async fn from_catalog(workbench: &Workbench, session: Uuid, schema: &str) -> Result<Self> {
        let mut state = workbench.state.lock().await;
        workbench
            .check_saved_source(&mut state)
            .await
            .map_err(|_| stale())?;
        let State::Connected(c) = &mut *state else {
            return Err(stale());
        };
        if c.metadata.session_id() != session
            || c.metadata.transaction_status() == TransactionStatus::Unknown
        {
            return Err(stale());
        }
        Ok(Self {
            target: WorkbenchTarget {
                schema: schema.to_owned(),
                ..c.target.clone()
            },
            origin: c.metadata.snapshot_origin().await.map_err(metadata_error)?,
            connector: c.editors.source.clone(),
            catalog: workbench.state.clone(),
            activity: c.editors.activity.clone(),
        })
    }

    async fn capture(&self) -> Result<CapturedSchema> {
        if let Some(current) = self.connector.revision_guard() {
            current().await.map_err(|_| stale())?;
        }
        let mut connection = self.connector.open().await.map_err(|_| interrupted())?;
        let capture = snapshot::capture(&mut connection.session, &self.target.schema)
            .await
            .map_err(driver_error)?;
        if capture.database != self.target.database
            || capture.role != self.origin.role
            || capture.server != self.origin.server
            || capture.database_oid != self.origin.database_oid
            || capture.content.schema != self.target.schema
        {
            return Err(stale());
        }
        connection
            .session
            .close()
            .await
            .map_err(|_| interrupted())?;
        Ok(capture)
    }

    async fn publish(
        &self,
        store: &store::Store,
        request: Uuid,
        switch: Arc<Switch>,
        capture: CapturedSchema,
    ) -> Result<SnapshotReceipt> {
        // Disconnect or replacement of the Explorer tab cannot interleave with local publication.
        let state = self.catalog.clone().lock_owned().await;
        if !matches!(&*state, State::Connected(c) if c.target.session_id == self.target.session_id
            && c.metadata.transaction_status() != TransactionStatus::Unknown)
        {
            return Err(stale());
        }
        if let Some(current) = self.connector.revision_guard() {
            current().await.map_err(|_| stale())?;
        }
        let connector = self.connector.clone();
        let target = self.target.clone();
        store
            .call(move |db| store::publish(db, request, &target, &capture, &switch, || {
                if !matches!(&*state, State::Connected(c) if c.metadata.transaction_status() != TransactionStatus::Unknown) {
                    return Err(interrupted());
                }
                if let EditorSource::Saved(profiles, owner, _) = connector {
                    profiles.check_open_revision(owner).map_err(|_| stale())?;
                }
                Ok(())
            }))
            .await
    }
}

fn driver_error(cause: SnapshotError) -> Error {
    let sqlstate = cause.sqlstate().map(str::to_owned);
    let kind = match &cause {
        SnapshotError::Unavailable => Kind::Denied,
        SnapshotError::Limit => Kind::Limit,
        SnapshotError::Changed => Kind::Stale,
        _ if sqlstate.as_deref() == Some("42501") => Kind::Denied,
        _ => Kind::Interrupted,
    };
    Error {
        kind,
        message: cause.to_string(),
        sqlstate,
    }
}

const READING: u8 = 0;
const CANCELLED: u8 = 1;
const PUBLISHING: u8 = 2;

#[derive(Default)]
struct Switch {
    state: AtomicU8,
    changed: Notify,
}
impl Switch {
    fn cancel(&self) -> bool {
        if self
            .state
            .compare_exchange(READING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.changed.notify_one();
        }
        self.state.load(Ordering::Acquire) == CANCELLED
    }
    // Only one worker waits here. notify_one retains a permit if the signal precedes the wait.
    async fn cancelled(&self) {
        if self.state.load(Ordering::Acquire) != CANCELLED {
            self.changed.notified().await;
        }
    }
    fn begin_publish(&self) -> Result<()> {
        self.state
            .compare_exchange(READING, PUBLISHING, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| interrupted())
    }
}

struct Ticket {
    schema: Option<String>,
    switch: Arc<Switch>,
    job: SnapshotJob,
}
#[derive(Clone)]
pub(crate) struct Snapshots {
    local: Result<store::Store>,
    diagram: Arc<std::sync::Mutex<Option<physical_er::Cached>>>,
    comparison: Arc<std::sync::Mutex<Option<comparison::Cached>>>,
    tickets: Arc<Mutex<HashMap<Uuid, Ticket>>>,
    apply: apply::Runtime,
    designer: designer::Runtime,
    /// Running migration applies and designer applies, with the window that started
    /// each. Quitting asks about them.
    pub(crate) migrations: crate::running_work::Registry,
    pub(crate) designs: crate::running_work::Registry,
}
impl Snapshots {
    pub(crate) fn open(dir: &Path) -> Self {
        Self {
            local: store::Store::open(dir),
            comparison: Default::default(),
            diagram: Default::default(),
            tickets: Default::default(),
            apply: apply::Runtime::new(dir.to_path_buf()),
            designer: designer::Runtime::new(dir),
            migrations: Default::default(),
            designs: Default::default(),
        }
    }
    fn local(&self) -> Result<&store::Store> {
        self.local.as_ref().map_err(Clone::clone)
    }

    async fn lookup(&self, session: Uuid, request: Uuid) -> Result<Option<SnapshotJob>> {
        self.local()?
            .call(move |db| store::job(db, session, request))
            .await
    }

    async fn start(
        &self,
        workbench: &Workbench,
        session: Uuid,
        request: Uuid,
        schema: String,
    ) -> Result<SnapshotJob> {
        identifier(&schema)?;
        if schema.starts_with("pg_") || schema == "information_schema" {
            return Err(error(Kind::Invalid, "Select a user schema from Explorer."));
        }
        let mut tickets = self.tickets.lock().await;
        if let Some(t) = tickets.get(&request) {
            return if t.job.session_id == session.to_string()
                && t.schema.as_deref().is_none_or(|name| name == schema)
            {
                Ok(t.job.clone())
            } else {
                Err(stale())
            };
        }
        if let Some(stored) = self.lookup(session, request).await? {
            return if stored.receipt.as_ref().is_some_and(|r| r.schema == schema) {
                Ok(stored)
            } else {
                Err(stale())
            };
        }
        let source = Source::from_catalog(workbench, session, &schema).await?;
        tickets.retain(|_, t| {
            t.job.phase == Phase::Capturing || t.job.session_id == session.to_string()
        });
        if tickets
            .values()
            .any(|t| t.job.phase == Phase::Capturing && t.job.session_id == session.to_string())
        {
            return Err(error(
                Kind::Invalid,
                "A schema capture is already in progress for this connection.",
            ));
        }
        if tickets.len() >= 4096
            || tickets
                .values()
                .filter(|t| t.job.phase == Phase::Capturing)
                .count()
                >= 4
        {
            return Err(limit());
        }
        let permit = workbench.jobs.admit().map_err(|s| error(Kind::Limit, s))?;
        let job = SnapshotJob {
            request_id: request.to_string(),
            session_id: session.to_string(),
            phase: Phase::Capturing,
            receipt: None,
            error: None,
        };
        let switch = Arc::new(Switch::default());
        tickets.insert(
            request,
            Ticket {
                job: job.clone(),
                schema: Some(schema),
                switch: switch.clone(),
            },
        );
        let service = self.clone();
        tauri::async_runtime::spawn(async move {
            // A dropped IPC listener never owns the job. A failed worker still leaves an observable outcome.
            let worker = service.clone();
            let control = switch.clone();
            let task = tauri::async_runtime::spawn(async move {
                let _permit = permit;
                worker.run(source, request, control).await
            });
            let outcome = match task.await {
                Ok(result) => result,
                Err(_) => match service.lookup(session, request).await {
                    Ok(Some(saved)) => saved.receipt.ok_or_else(interrupted),
                    _ => Err(interrupted()),
                },
            };
            let mut tickets = service.tickets.lock().await;
            if outcome.is_ok() {
                tickets.remove(&request); // The immutable receipt takes over status and replay.
            } else if let Some(t) = tickets.get_mut(&request) {
                if switch.state.load(Ordering::Acquire) == CANCELLED {
                    t.job.phase = Phase::Cancelled;
                    t.job.error = None;
                } else {
                    t.job.phase = Phase::Failed;
                    t.job.error = outcome.err();
                }
            }
        });
        Ok(job)
    }

    async fn run(
        &self,
        source: Source,
        request: Uuid,
        switch: Arc<Switch>,
    ) -> Result<SnapshotReceipt> {
        let mut audit = ReadActivity::open(
            source.activity.clone(),
            uuid(&source.target.connection_id)?,
            source.target.connection_revision,
        )
        .await
        .map_err(|_| storage())?;
        let admitted = audit.begin_read(Action::Metadata, request).await;
        if admitted.is_err() {
            let _ = audit.close().await;
            return Err(storage());
        }
        let result = tokio::select! {
            biased;
            () = switch.cancelled() => Err(interrupted()),
            capture = tokio::time::timeout(Duration::from_secs(75), source.capture()) => {
                match capture {
                    Ok(Ok(capture)) => source.publish(self.local()?, request, switch.clone(), capture).await,
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(interrupted()),
                }
            }
        };
        let state = if result.is_ok() {
            OperationState::Completed
        } else if switch.state.load(Ordering::Acquire) == CANCELLED {
            OperationState::Cancelled
        } else {
            OperationState::Failed
        };
        // A saved receipt is definitive even if the auxiliary activity journal stops responding.
        let _ = audit.finish(state).await;
        let _ = audit.close().await;
        result
    }

    async fn status(
        &self,
        session: Uuid,
        request: Uuid,
        cancel: Option<&Workbench>,
    ) -> Result<SnapshotJob> {
        let mut tickets = self.tickets.lock().await;
        if let Some(t) = tickets.get_mut(&request) {
            if t.job.session_id != session.to_string() {
                return Err(stale());
            }
            if cancel.is_some() && t.job.phase == Phase::Capturing && t.switch.cancel() {
                t.job.phase = Phase::Cancelled;
            }
            return Ok(t.job.clone());
        }
        if let Some(job) = self.lookup(session, request).await? {
            return Ok(job);
        }
        let Some(workbench) = cancel else {
            return Err(stale());
        };
        // Cancel can reach native admission before a delayed Start. Retain its fence for this
        // Explorer session so a late delivery cannot create a capture after cancellation.
        let state = workbench.state.lock().await;
        if !matches!(&*state,State::Connected(c) if c.metadata.session_id()==session) {
            return Err(stale());
        }
        tickets.retain(|_, t| {
            t.job.phase == Phase::Capturing || t.job.session_id == session.to_string()
        });
        if tickets.len() >= 4096 {
            return Err(limit());
        }
        let job = SnapshotJob {
            session_id: session.to_string(),
            request_id: request.to_string(),
            phase: Phase::Cancelled,
            receipt: None,
            error: None,
        };
        let switch = Arc::new(Switch::default());
        switch.cancel();
        tickets.insert(
            request,
            Ticket {
                schema: None,
                switch,
                job: job.clone(),
            },
        );
        Ok(job)
    }
}

#[tauri::command]
pub(crate) async fn snapshot_start(
    workbench: crate::workspaces::Scoped<Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    session_id: String,
    schema: String,
    request_id: String,
) -> Result<SnapshotJob> {
    snapshots
        .start(&workbench, uuid(&session_id)?, uuid(&request_id)?, schema)
        .await
}
#[tauri::command]
pub(crate) async fn snapshot_status(
    snapshots: tauri::State<'_, Snapshots>,
    session_id: String,
    request_id: String,
) -> Result<SnapshotJob> {
    snapshots
        .status(uuid(&session_id)?, uuid(&request_id)?, None)
        .await
}
#[tauri::command]
pub(crate) async fn snapshot_cancel(
    workbench: crate::workspaces::Scoped<Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    session_id: String,
    request_id: String,
) -> Result<SnapshotJob> {
    snapshots
        .status(uuid(&session_id)?, uuid(&request_id)?, Some(&workbench))
        .await
}
#[tauri::command]
pub(crate) async fn snapshot_list(
    snapshots: tauri::State<'_, Snapshots>,
    connection_id: Option<String>,
    schema: Option<String>,
    offset: u32,
) -> Result<SnapshotReceiptPage> {
    let connection = connection_id.as_deref().map(uuid).transpose()?;
    if let Some(name) = &schema {
        identifier(name)?;
    }
    snapshots
        .local()?
        .call(move |db| store::list(db, connection, schema.as_deref(), offset))
        .await
}
#[tauri::command]
pub(crate) async fn snapshot_tables(
    snapshots: tauri::State<'_, Snapshots>,
    snapshot_id: String,
    offset: u32,
) -> Result<SnapshotTablesPage> {
    let id = uuid(&snapshot_id)?;
    snapshots
        .local()?
        .call(move |db| store::tables(db, id, offset))
        .await
}
#[tauri::command]
pub(crate) async fn snapshot_definitions(
    snapshots: tauri::State<'_, Snapshots>,
    snapshot_id: String,
    table: String,
    section: SnapshotSection,
    offset: u32,
    comparison_reference_id: Option<String>,
    comparison_target_id: Option<String>,
) -> Result<SnapshotDefinitionsPage> {
    let id = uuid(&snapshot_id)?;
    identifier(&table)?;
    match (comparison_reference_id, comparison_target_id) {
        (Some(reference), Some(target)) => {
            return snapshots
                .with_comparison(reference, target, move |pair, db| {
                    let object = datastratum_core::ComparisonObject {
                        table: table.clone(),
                        kind: datastratum_core::ComparisonKind::Table,
                        name: table.clone(),
                    };
                    let authorized = pair.detail(&object).is_some_and(|d| {
                        (d.reference_id == snapshot_id && d.reference.is_some())
                            || (d.target_id == snapshot_id && d.target.is_some())
                    });
                    if !authorized {
                        return Err(error(
                            Kind::Invalid,
                            "That table is not an observed one-sided table in this capture pair.",
                        ));
                    }
                    // The verified pair and the detail page share the same SQLite read transaction.
                    store::definitions(db, id, table, section, offset)
                })
                .await;
        }
        (None, None) => (),
        _ => {
            return Err(error(
                Kind::Invalid,
                "Both saved capture identities are required for a comparison.",
            ));
        }
    }
    snapshots
        .local()?
        .call(move |db| store::definitions(db, id, table, section, offset))
        .await
}

#[tauri::command]
pub(crate) async fn snapshot_schemas(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    after: Option<String>,
) -> Result<datastratum_core::SnapshotSchemasPage> {
    let session = uuid(&session_id)?;
    if let Some(name) = &after {
        identifier(name)?;
    }
    let mut state = workbench.state.lock().await;
    workbench
        .check_saved_source(&mut state)
        .await
        .map_err(|_| stale())?;
    let State::Connected(c) = &mut *state else {
        return Err(stale());
    };
    if c.metadata.session_id() != session {
        return Err(stale());
    }
    let result = c.metadata.snapshot_schemas(after.as_deref()).await;
    workbench
        .check_saved_source(&mut state)
        .await
        .map_err(|_| stale())?;
    if !matches!(&*state,State::Connected(c) if c.metadata.session_id()==session && c.metadata.transaction_status()!=TransactionStatus::Unknown)
    {
        return Err(stale());
    }
    result.map_err(metadata_error)
}

fn metadata_error(error: datastratum_application::Error) -> Error {
    match error {
        datastratum_application::Error::Database(d)
        | datastratum_application::Error::DatabaseAndAudit(d) => {
            driver_error(SnapshotError::Database(d))
        }
        _ => storage(),
    }
}
