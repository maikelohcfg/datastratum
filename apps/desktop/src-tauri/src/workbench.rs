pub(crate) mod administration;
pub(crate) mod ai_catalog;
pub(crate) mod analytics;
mod builder;
#[cfg(all(test, feature = "fixtures"))]
mod builder_tests;
pub(crate) mod catalog;
mod discovery;
#[cfg(test)]
mod draft_tests;
pub(crate) mod duckdb_editors;
pub(crate) mod duckdb_sources;
pub(crate) mod duckdb_writer;
mod editors;
#[cfg(test)]
mod history_tests;
pub(crate) mod live_diagram;
mod local_query_export;
mod movement;
mod movement_duckdb;
mod movement_mysql;
mod movement_postgres;
pub(crate) mod movement_rows;
mod movement_sqlite;
mod mysql;
pub(crate) mod mysql_editors;
pub(crate) mod mysql_tables;
mod page_editors;
mod query_export_pg;
mod row_pages;
pub(crate) mod snapshots;
pub(crate) mod sqlite_catalog;
pub(crate) mod sqlite_editors;
pub(crate) mod sqlite_files;
pub(crate) mod sqlite_tables;
pub(crate) mod sqlserver;
mod state_cell;
#[cfg(all(test, feature = "fixtures"))]
mod table_lifecycle_tests;
mod table_release;
#[cfg(all(test, feature = "fixtures"))]
mod table_tests;
mod tables;
pub(crate) use tables::TableExportSource;

use self::editors::{EditorHandles, EditorRegistry, EditorSource};
use crate::profile_network::LiveDatabase;
use crate::profiles::Profiles;
use crate::workspaces::held::Held;
use datastratum_activity::{Actor, Journal};
use datastratum_application::connection::{ConnectionMode, LauncherConnection};
use datastratum_application::{Activity, MetadataSession};
use datastratum_core::{
    MetadataPage, ProfileEnvironment, ProfileFields, Value, WorkbenchContext, WorkbenchTarget,
};
use datastratum_postgres::{Event, PageLimits, Session, TransactionStatus};
use state_cell::StateCell;
use std::{collections::HashSet, fs, future::ready, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use uuid::Uuid;

/// How long one PostgreSQL catalog read may wait for the server while it holds this
/// workspace's state. A read that outlives it fails and retires only the catalog
/// session's native connection; SQL and Data tabs keep their sessions and any open
/// transaction, because a slow lookup is no reason to roll back someone's work.
const CATALOG_DEADLINE: Duration = Duration::from_secs(15);
const CLOSED_MEANWHILE: &str =
    "This connection was closed while the request waited, so what it opened has been closed again.";
const CATALOG_EXPIRED: &str = "The database did not answer this catalog read within 15 seconds, so DataStratum closed the Explorer's catalog session. SQL and Data tabs keep their sessions and any open transaction. Refresh the Explorer or choose Try again to reopen the catalog.";

pub struct Workbench {
    pub(crate) jobs: crate::background_jobs::Jobs,
    pub(crate) keys: crate::key_browser::KeyBrowser,
    launch: Option<(ConnectionMode, PathBuf)>,
    state: StateCell,
    file_choices: Mutex<sqlite_files::Choices>,
    sqlite_sample_opens: Mutex<HashSet<Uuid>>,
    duck_choices: Mutex<duckdb_sources::Choices>,
    duckdb_count: Arc<std::sync::Mutex<Vec<DuckdbCount>>>,
    /// The page of this workspace's window that DuckDB Table Data commands belong to,
    /// advanced when the window's page is replaced. Each tab keeps the page it opened in.
    duckdb_page: std::sync::atomic::AtomicU64,
    /// Whether the MySQL-protocol server last connected reported itself as MariaDB. Usage
    /// statistics read it without the state lock, so recording an event never waits on
    /// database work.
    mysql_mariadb: std::sync::atomic::AtomicBool,
    /// Tests: set while `hold_duckdb_release`'s guard lives.
    #[cfg(test)]
    hold_duckdb_release: Arc<std::sync::atomic::AtomicBool>,
    analytics_opens: Mutex<HashSet<Uuid>>,
    handles: EditorHandles,
    page_editors: page_editors::PageEditors,
    tables: tables::TableHandles,
    /// MySQL and SQLite Data tabs, reachable without the state lock.
    releases: table_release::Releases,
    draft_handoffs: builder::Handoffs,
    /// PostgreSQL editor sessions draw from one desktop-wide pool shared by every
    /// open connection workspace.
    pub(crate) editor_slots: Arc<tokio::sync::Semaphore>,
    /// Sessions this workbench ended on its own (a lost catalog, a changed profile) that
    /// did not confirm their end. Closing the workspace reports them.
    unconfirmed: std::sync::Mutex<Vec<String>>,
    /// Set under the state lock by the workspace's final close. A command that was
    /// waiting when the close ran and then opened a session finds it set.
    sealed: std::sync::atomic::AtomicBool,
}

/// A DuckDB Table Data read or count, registered before it waits for the source lock so
/// Cancel can reach it at any point. A cancel that arrives before its read is kept, with
/// `waiting` false, so the read starts already cancelled.
struct DuckdbCount {
    session: String,
    tab: Uuid,
    token: Uuid,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    waiting: bool,
}

enum State {
    Disconnected,
    Pending,
    Connected(Box<Connected>),
    Mysql(Box<mysql::MysqlSession>),
    SqlServer(Box<sqlserver::SqlServerSession>),
    Analytics(Box<analytics::Local>),
    Duckdb(Box<duckdb_sources::LocalSource>),
    DuckdbClosed(
        Box<datastratum_core::DuckdbSourceReceipt>,
        datastratum_core::DuckdbSourceError,
    ),
    Sqlite(Box<sqlite_files::LocalSession>),
    SqliteClosed(
        Box<datastratum_core::SqliteFileReceipt>,
        datastratum_core::SqliteFileError,
    ),
    Failed(String),
    ProfileClosed {
        changed: bool,
    },
}

/// Drop the closed editors of a replaced page from the source that kept them.
fn forget_editors(state: &mut State, released: &[Uuid]) {
    match state {
        State::Mysql(session) => session.editors.forget(released),
        State::Sqlite(session) => session.editors.forget(released),
        State::Duckdb(source) => source.editors.forget(released),
        _ => {}
    }
}

/// What a committed workbench state holds, for registry-wide lookups.
fn held(state: &State) -> Held {
    match state {
        State::Pending => Held::launching(),
        State::Connected(c) => Held::connection(
            c.target.connection_id.clone(),
            c.target.connection_revision,
            c.target.session_id.clone(),
            !c.target.environment_launched,
        )
        .in_database(&c.target.database),
        State::Mysql(c) => Held::connection(
            c.owner.0.to_string(),
            c.owner.1,
            c.target.session_id.clone(),
            true,
        )
        .in_database(&c.target.database),
        State::SqlServer(c) => Held::connection(
            c.source.owner.0.to_string(),
            c.source.owner.1,
            c.target.session_id.clone(),
            true,
        )
        .in_database(&c.target.database),
        State::Analytics(local) => Held::local(local.id().to_owned()),
        State::Duckdb(c) => Held::local(c.receipt.session_id.clone()),
        State::Sqlite(c) => Held::local(c.receipt.session_id.clone()),
        _ => Held::default(),
    }
}

struct Connected {
    target: WorkbenchTarget,
    metadata: MetadataSession,
    administration: Arc<Mutex<Option<administration::Receipt>>>,
    smoke_objects: Vec<String>,
    editors: EditorRegistry,
}

fn accepts_catalog_schema(target: &WorkbenchTarget, schema: &str) -> bool {
    schema == target.schema
        || !target.environment_launched
            && !schema.is_empty()
            && schema.len() <= 63
            && !schema.contains('\0')
}

struct Origin {
    id: Uuid,
    revision: u32,
    name: Option<String>,
    environment: String,
    host: String,
    port: u16,
    source: EditorSource,
}

/// Tests: holds one workbench's DuckDB release until dropped.
#[cfg(test)]
pub(crate) struct DuckdbReleaseHold(Arc<std::sync::atomic::AtomicBool>);

#[cfg(test)]
impl Drop for DuckdbReleaseHold {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

impl Workbench {
    /// A standalone workbench with its own limits, for native tests.
    #[cfg(test)]
    pub fn new(pending: Option<(ConnectionMode, PathBuf)>) -> Self {
        Self::with_shared(pending, &crate::workspaces::Shared::default())
    }

    /// Create one connection workspace's state machine over the desktop-wide limits.
    pub(crate) fn with_shared(
        pending: Option<(ConnectionMode, PathBuf)>,
        shared: &crate::workspaces::Shared,
    ) -> Self {
        let state = if pending.is_some() {
            State::Pending
        } else {
            State::Disconnected
        };
        Self {
            launch: pending,
            jobs: shared.jobs.clone(),
            editor_slots: shared.editor_slots.clone(),
            keys: Default::default(),
            file_choices: Default::default(),
            sqlite_sample_opens: Default::default(),
            duck_choices: Default::default(),
            duckdb_count: Default::default(),
            duckdb_page: Default::default(),
            mysql_mariadb: Default::default(),
            #[cfg(test)]
            hold_duckdb_release: Default::default(),
            analytics_opens: Default::default(),
            handles: EditorHandles::default(),
            page_editors: Default::default(),
            tables: tables::TableHandles::default(),
            releases: Default::default(),
            draft_handoffs: builder::Handoffs::default(),
            state: StateCell::new(state),
            unconfirmed: Default::default(),
            sealed: Default::default(),
        }
    }

    pub async fn context(&self, retry: bool) -> Result<WorkbenchContext, String> {
        let mut state = self.state.lock().await;
        if let Some(context) = duckdb_sources::context(&mut state).await {
            return Ok(context);
        }
        if let Some(context) = sqlite_files::context(&mut state).await {
            return Ok(context);
        }
        self.check_saved_source(&mut state).await?;
        if matches!(&*state, State::Connected(c) if c.lost()) {
            self.end_closed_session(&mut state, false).await;
        }
        if retry {
            self.reopen_catalog(&mut state).await?;
        }
        if let State::Mysql(connection) = &mut *state {
            let closed = connection.client.ping().await.is_err();
            self.check_saved_source(&mut state).await?;
            if closed && matches!(*state, State::Mysql(_)) {
                self.end_closed_session(&mut state, false).await;
            }
        }
        if let State::SqlServer(connection) = &mut *state {
            let closed = connection.client.ping().await.is_err();
            self.check_saved_source(&mut state).await?;
            if closed && matches!(*state, State::SqlServer(_)) {
                self.end_closed_session(&mut state, false).await;
            }
        }
        if let Some((mode, directory)) = &self.launch
            && (matches!(*state, State::Pending) || retry && matches!(*state, State::Failed(_)))
        {
            *state =
                match Connected::open(*mode, directory.clone(), self.editor_slots.clone()).await {
                    Ok(connection) => State::Connected(Box::new(connection)),
                    Err(message) => State::Failed(message),
                };
        }
        match &*state {
            State::Connected(connection) => Ok(WorkbenchContext::Connected {
                target: Box::new(connection.target.clone()),
            }),
            State::Mysql(c) => Ok(WorkbenchContext::Connected {
                target: Box::new(c.target.clone()),
            }),
            State::SqlServer(c) => Ok(WorkbenchContext::Connected {
                target: Box::new(c.target.clone()),
            }),
            State::Analytics(local) => Ok(WorkbenchContext::Analytics {
                workspace_id: local.id().to_owned(),
            }),
            State::Failed(message) => Err(message.clone()),
            State::ProfileClosed { changed } => {
                Ok(WorkbenchContext::ProfileClosed { changed: *changed })
            }
            _ => Ok(WorkbenchContext::Disconnected),
        }
    }

    pub async fn columns(
        &self,
        id: &str,
        schema: &str,
        table: &str,
    ) -> Result<datastratum_core::MetadataColumns, String> {
        if [schema, table]
            .iter()
            .any(|n| n.is_empty() || n.len() > 63 || n.contains('\0'))
        {
            return Err("Invalid PostgreSQL identifier.".into());
        }
        let mut state = self.state.lock().await;
        self.check_saved_source(&mut state).await?;
        let State::Connected(connection) = &mut *state else {
            return Err("No active PostgreSQL session.".into());
        };
        if id != connection.target.session_id || !accepts_catalog_schema(&connection.target, schema)
        {
            return Err("The catalog session or selected schema changed.".into());
        }
        if connection.metadata.expired() {
            return Err(CATALOG_EXPIRED.into());
        }
        let result = connection.metadata.columns(schema, table).await;
        if connection.metadata.expired() {
            return Err(CATALOG_EXPIRED.into());
        }
        self.finish_metadata_read(&mut state).await?;
        result.map_err(|e| e.to_string())
    }

    pub async fn objects(
        &self,
        session_id: &str,
        schema: &str,
        after: Option<&str>,
        limit: u16,
        smoke: bool,
    ) -> Result<MetadataPage, String> {
        self.objects_matching(session_id, schema, after, limit, smoke, "")
            .await
    }

    pub async fn objects_matching(
        &self,
        session_id: &str,
        schema: &str,
        after: Option<&str>,
        limit: u16,
        smoke: bool,
        search: &str,
    ) -> Result<MetadataPage, String> {
        let mut state = self.state.lock().await;
        self.check_saved_source(&mut state).await?;
        if !matches!(&*state, State::Connected(c) if session_id == c.target.session_id && accepts_catalog_schema(&c.target, schema))
        {
            return Err(match &*state {
                State::Connected(_) => {
                    "This request belongs to a different database session or schema."
                }
                _ => "No active database session.",
            }
            .into());
        }
        if !(1..=500).contains(&limit)
            || after.is_some_and(|s| s.len() > 63 || s.contains('\0'))
            || search.len() > 256
            || search.contains('\0')
        {
            return Err("Invalid metadata page request.".into());
        }
        // Listing objects is how the Explorer loads or refreshes, so it reopens a catalog
        // session that an earlier read retired at the deadline.
        self.reopen_catalog(&mut state).await?;
        let State::Connected(connection) = &mut *state else {
            return Err("No active database session.".into());
        };
        let result = connection
            .metadata
            .list_matching(Actor::Desktop, schema, after, limit, search)
            .await;
        if connection.metadata.expired() {
            return Err(CATALOG_EXPIRED.into());
        }
        if let Ok(page) = &result
            && smoke
            && after.is_none()
            && search.is_empty()
        {
            connection.smoke_objects = page.objects.iter().map(|item| item.name.clone()).collect();
        }
        self.finish_metadata_read(&mut state).await?;
        result.map_err(|e| e.to_string())
    }

    /// Reopen a catalog session whose read outlived [`CATALOG_DEADLINE`], on a new native
    /// connection from the same source, keeping its session identity so SQL and Data
    /// tabs stay bound to it. Bounded by the same deadline.
    async fn reopen_catalog(&self, state: &mut State) -> Result<(), String> {
        let State::Connected(connection) = state else {
            return Ok(());
        };
        if !connection.metadata.expired() {
            return Ok(());
        }
        let reopened = tokio::time::timeout(CATALOG_DEADLINE, async {
            let mut native = connection.editors.source.open().await?.session;
            let (database, schema, _) = server_identity(&mut native).await?;
            if database != connection.target.database || schema != connection.target.schema {
                return Err(
                    "The reopened catalog session reached a different database or schema.".into(),
                );
            }
            Ok::<_, String>(native)
        })
        .await;
        match reopened {
            Ok(Ok(native)) => {
                let retired = connection.metadata.replace_native(native);
                // Its connection was already aborted when the read was dropped.
                let _ = retired.close().await;
                *connection.administration.lock().await = None;
                Ok(())
            }
            Ok(Err(message)) => Err(format!(
                "The catalog session could not be reopened: {}. SQL and Data tabs keep their sessions.",
                message.trim_end().trim_end_matches('.')
            )),
            Err(_) => Err("The database did not answer within 15 seconds, so the catalog session could not be reopened. SQL and Data tabs keep their sessions and any open transaction.".into()),
        }
    }

    async fn finish_metadata_read(&self, state: &mut State) -> Result<(), String> {
        if matches!(&*state, State::Connected(c) if c.lost()) {
            self.end_closed_session(state, false).await;
        } else {
            self.check_saved_source(state).await?;
            if matches!(*state, State::ProfileClosed { .. }) {
                return Err(
                    "This profile changed during the read. Reopen it before continuing.".into(),
                );
            }
        }
        Ok(())
    }

    /// An admitted fixture's local verification can finish after disconnecting its
    /// owner. Switching the workbench to a different database retires that session.
    pub(crate) async fn permits_fixture_receipt(&self, session: Uuid) -> bool {
        let state = self.state.lock().await;
        match &*state {
            State::Connected(c) => c.metadata.session_id() == session,
            State::Disconnected | State::ProfileClosed { .. } | State::Failed(_) => true,
            _ => false,
        }
    }

    /// Check the Explorer's session binding without issuing any SQL on its shared connection.
    /// Cancellable workers use this fence and recheck native identity on their own session.
    pub(crate) async fn has_saved_postgres_binding(&self, target: &WorkbenchTarget) -> bool {
        let state = self.state.lock().await;
        Self::saved_binding(&state, target)
    }

    pub(crate) async fn saved_postgres_target(&self) -> Option<WorkbenchTarget> {
        let state = self.state.lock().await;
        match &*state {
            State::Connected(c) if Self::saved_binding(&state, &c.target) => Some(c.target.clone()),
            _ => None,
        }
    }

    pub(crate) async fn with_saved_postgres_binding<T>(
        &self,
        target: &WorkbenchTarget,
        action: impl FnOnce() -> T,
    ) -> Option<T> {
        let state = self.state.lock().await;
        Self::saved_binding(&state, target).then(action)
    }

    /// Borrow the native login handle only from the exact live PostgreSQL
    /// workspace already named by this operation's authority.
    pub(crate) async fn saved_postgres_profiles(
        &self,
        target: &WorkbenchTarget,
    ) -> Option<Profiles> {
        let state = self.state.lock().await;
        Self::saved_profiles(&state, target).cloned()
    }

    fn saved_binding(state: &State, target: &WorkbenchTarget) -> bool {
        Self::saved_profiles(state, target).is_some()
    }

    fn saved_profiles<'a>(state: &'a State, target: &WorkbenchTarget) -> Option<&'a Profiles> {
        let State::Connected(connection) = state else {
            return None;
        };
        let EditorSource::Saved(profiles, ..) = &connection.editors.source else {
            return None;
        };
        (connection.target == *target
            && connection.metadata.transaction_status() == TransactionStatus::Idle)
            .then_some(profiles)
    }

    pub(crate) async fn saved_postgres_origin(
        &self,
        session: Uuid,
    ) -> Result<
        (
            WorkbenchTarget,
            datastratum_postgres::administration::Identity,
        ),
        String,
    > {
        let mut state = self.state.lock().await;
        self.check_saved_source(&mut state).await?;
        let State::Connected(c) = &mut *state else {
            return Err("Open the database through its saved PostgreSQL profile.".into());
        };
        if c.metadata.session_id() != session
            || c.editors.source.revision_guard().is_none()
            || c.metadata.transaction_status() != TransactionStatus::Idle
        {
            return Err(
                "Reopen the selected database through its saved PostgreSQL profile.".into(),
            );
        }
        let identity = c
            .metadata
            .administration_identity()
            .await
            .map_err(|error| match error.sqlstate {
                Some(code) => format!("{} [PostgreSQL SQLSTATE {code}]", error.message),
                None => error.message,
            })?;
        Ok((c.target.clone(), identity))
    }

    pub(crate) async fn backup_source(
        &self,
        session: Uuid,
    ) -> Result<
        (
            WorkbenchTarget,
            Result<datastratum_postgres::backup::Database, String>,
            Profiles,
        ),
        String,
    > {
        let mut state = self.state.lock().await;
        self.check_saved_source(&mut state).await?;
        let State::Connected(c) = &mut *state else {
            return Err("Open a saved PostgreSQL database to back it up.".into());
        };
        let saved = match &c.editors.source {
            EditorSource::Saved(profiles, ..) => Some(profiles),
            EditorSource::Launcher(_) => None,
        };
        let profiles = saved_backup_source(
            saved,
            c.metadata.session_id() == session,
            c.metadata.transaction_status(),
        )?;
        let origin = c
            .metadata
            .backup_origin()
            .await
            .map_err(|e| match e.sqlstate {
                Some(code) => format!("{} [PostgreSQL SQLSTATE {code}]", e.message),
                None => e.message,
            });
        Ok((c.target.clone(), origin, profiles.clone()))
    }

    pub async fn confirms_rendered_object(&self, session_id: &str, first: &str) -> bool {
        let state = self.state.lock().await;
        match &*state {
            State::Connected(c) => {
                c.target.session_id == session_id
                    && c.smoke_objects.iter().any(|name| name == first)
            }
            State::Mysql(c) => c.target.session_id == session_id && first == "database-connection",
            State::SqlServer(c) => {
                c.target.session_id == session_id && first == "database-connection"
            }
            _ => false,
        }
    }

    /// What this workspace's relational, file or analytical state machine held when its
    /// state lock was last released. Reading it never waits on that state machine's I/O.
    /// Key-value and document sessions are published by their own browsers.
    pub(crate) fn held(&self) -> Held {
        self.state.held()
    }

    /// Take the desktop-wide profile action lock once this workspace's own state is free,
    /// so a command never holds that lock while it waits on this workspace's network I/O
    /// and another workspace's connect, file open or profile edit is not delayed by it.
    ///
    /// Another command of this workspace can still take the state lock between the check
    /// and the command's own use of it. Closing that gap would mean handing the state
    /// guard to every command body. It is left open because the state lock is held across
    /// network I/O mostly for bounded waits: a catalog read until its 15-second deadline,
    /// a catalog reopen until its connect timeout, a MySQL ping until its 10-second I/O
    /// timeout, and a close until the waits in `Session::close`, the SQL tab's close and a
    /// Data tab read stopped by the close. One wait at close is not bounded: a Data tab
    /// Apply in flight is waited for until it ends, because abandoning it would lose its
    /// receipt. A command that lands in the gap behind such a close holds this lock, and
    /// delays other workspaces' profile actions, for as long as that Apply runs.
    pub(crate) async fn profile_action(
        &self,
        actions: &Arc<Mutex<()>>,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        loop {
            self.state.wait_free().await;
            let guard = actions.clone().lock_owned().await;
            if self.state.is_free() {
                return guard;
            }
        }
    }

    /// Close every session this workbench holds. An error lists what did not confirm
    /// that it closed; the workbench is disconnected either way.
    pub async fn close(&self) -> Result<(), String> {
        self.close_sealing(false).await
    }

    /// The workspace's final close. It seals the workbench under the state lock, so a
    /// command that takes the lock after it knows that its workspace has left.
    pub(crate) async fn close_final(&self) -> Result<(), String> {
        self.close_sealing(true).await
    }

    /// Call after a command that may have opened a session, once it returns. If the
    /// workspace's final close ran while the command waited, the command's session lives
    /// in a workspace that has left: close it now, so its end is recorded, and return the
    /// error the command should report instead of its result.
    pub(crate) async fn closed_meanwhile(&self) -> Option<String> {
        if !self.sealed.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let ended = self.close_sealing(true).await;
        let keys = self.keys.shutdown().await.err().map(|e| e.message);
        let mut message = String::from(CLOSED_MEANWHILE);
        for error in [ended.err(), keys].into_iter().flatten() {
            message.push(' ');
            message.push_str(&error);
        }
        Some(message)
    }

    /// Stop this workspace's Data tab requests at once, before an exit closes it: the
    /// PostgreSQL requests here, and the MySQL, MariaDB and SQLite tabs through
    /// `release_engine_tables`.
    pub(crate) fn stop_tables(&self) {
        self.tables.stop_all();
        // MySQL, MariaDB and SQLite Data tabs: their stops are recorded now, and the
        // runtime sends MySQL's KILL QUERY and closes the tabs while the exit waits;
        // the workspace's own close, within that wait, sends the same stop.
        tauri::async_runtime::spawn(self.release_engine_tables());
    }

    /// Close this workspace's PostgreSQL Data tabs after its window's page was replaced:
    /// a release for `workbench_windows::page_loaded`.
    pub(crate) fn release_tables(
        &self,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send + use<> {
        self.tables.close_all(None)
    }

    /// Tests: until the guard is dropped, this workbench's DuckDB release does not ask
    /// for the state lock, so that a command of the new page reaches the lock first.
    #[cfg(test)]
    pub(crate) fn hold_duckdb_release(&self) -> DuckdbReleaseHold {
        self.hold_duckdb_release
            .store(true, std::sync::atomic::Ordering::Release);
        DuckdbReleaseHold(self.hold_duckdb_release.clone())
    }

    /// Close the DuckDB Table Data tabs that this workspace's window opened before its page
    /// was replaced, for `workbench_windows::page_loaded`. Their running reads are told to
    /// stop before this returns, without waiting for any lock; the future closes the tabs
    /// once it has the source, so a save in flight ends first, as on a tab close. Tabs the
    /// new page opens are kept. A new page's Table Data open that reaches the source before
    /// this future also closes the old page's tabs, before it counts the open tabs.
    pub(crate) fn release_duckdb_tables(
        &self,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send + use<> {
        use std::sync::atomic::Ordering;
        // Advanced first: a read of the old page that registers after the stops below
        // finds the page moved and starts cancelled.
        let replaced = self.duckdb_page.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(reads) = self.duckdb_count.lock() {
            for read in reads.iter().filter(|read| read.waiting) {
                read.cancel.store(true, Ordering::Release);
            }
        }
        let state = self.state.clone();
        #[cfg(test)]
        let hold = self.hold_duckdb_release.clone();
        async move {
            #[cfg(test)]
            while hold.load(Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let mut state = state.lock().await;
            match &mut *state {
                State::Duckdb(source) => source.release_tabs(replaced).await,
                _ => Ok(()),
            }
        }
    }

    /// Close this workspace's SQL editors; see `workbench_windows::page_loaded`.
    /// Every stop is signalled before this returns, without the state lock. An
    /// editor running a query export is closed once that export ends, and a
    /// PostgreSQL hand-off the page has not adopted yet stays for the page that
    /// adopts it.
    pub(crate) fn release_editors(
        &self,
        exporting: &crate::query_export::ExportingEditors,
    ) -> impl std::future::Future<Output = ()> + Send + use<> {
        let editors = self.page_editors.take(|| self.handles.take_adopted());
        let state = Arc::new(self.state.downgrade());
        // Each closed editor leaves its source as its own close ends.
        let closed = Arc::new(move |id: Uuid| -> page_editors::Closing {
            let state = Arc::clone(&state);
            Box::pin(async move {
                if let Some(state) = state.upgrade() {
                    forget_editors(&mut *state.lock().await, &[id]);
                }
            })
        });
        page_editors::release(editors, exporting, closed)
    }

    /// Hold the next SQL editor open after its native open; see `PageEditors::opened`.
    #[cfg(test)]
    pub(crate) fn pause_next_editor_open(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<Uuid>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        self.page_editors.pause_next_open()
    }

    async fn close_sealing(&self, seal: bool) -> Result<(), String> {
        // A running DuckDB Table Data read holds the state lock: stop it rather than wait.
        if let Ok(reads) = self.duckdb_count.lock() {
            for read in reads.iter().filter(|read| read.waiting) {
                read.cancel
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
        let mut state = self.state.lock().await;
        if seal {
            self.sealed
                .store(true, std::sync::atomic::Ordering::Release);
        }
        let closed = match std::mem::replace(&mut *state, State::Disconnected) {
            State::Analytics(mut local) => local.close().await.map_err(|e| e.message),
            State::Duckdb(c) => c.close().await.map_err(|e| e.message),
            State::Sqlite(c) => c.close().await.map_err(|e| e.message),
            State::Connected(c) => c.close(&self.handles, &self.tables).await,
            State::Mysql(c) => c.close().await,
            State::SqlServer(c) => c.close().await,
            _ => Ok(()),
        };
        self.duck_choices.lock().await.reset();
        let tables = self.tables.close_all(None).await;
        let mut errors = self.take_unconfirmed();
        errors.extend([closed, tables].into_iter().filter_map(Result::err));
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" "))
        }
    }

    /// Whether a connection (with `None`) or this saved profile is open here, as of the
    /// last committed state. It never waits on this workspace's network I/O, so callers
    /// holding a desktop-wide lock cannot be stalled by an unreachable server.
    pub async fn has_active(&self, profile: Option<Uuid>) -> bool {
        self.keys.has_active(profile).await || self.held().has_active(profile)
    }

    #[cfg(test)]
    pub async fn disconnect(&self, profile: Uuid, session: Uuid) -> Result<(), String> {
        self.disconnect_releasing(profile, session, None).await
    }

    /// End this workbench's connection to `profile`. `action`, the desktop-wide profile
    /// action lock, is released once the session is taken out of the state, before
    /// waiting for its tabs and catalog to end, so a stalled route cannot hold it. The
    /// state lock is kept until they end, so the published record still reserves the
    /// profile meanwhile.
    pub(crate) async fn disconnect_releasing(
        &self,
        profile: Uuid,
        session: Uuid,
        action: Option<tokio::sync::OwnedMutexGuard<()>>,
    ) -> Result<(), String> {
        let mut state = self.state.lock().await;
        let owns = match &*state {
            State::Connected(c) => {
                c.target.connection_id == profile.to_string() && c.metadata.session_id() == session
            }
            State::Mysql(c) => c.owner.0 == profile && c.target.session_id == session.to_string(),
            State::SqlServer(c) => c.source.owner.0 == profile && c.source.catalog == session,
            _ => false,
        };
        if !owns {
            return Err("This session is no longer active.".into());
        }
        let previous = std::mem::replace(&mut *state, State::Disconnected);
        drop(action);
        let closed = match previous {
            State::Connected(c) => c.close(&self.handles, &self.tables).await,
            State::Mysql(c) => c.close().await,
            State::SqlServer(c) => c.close().await,
            _ => unreachable!(),
        };
        let mut errors = self.take_unconfirmed();
        errors.extend(closed.err());
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" "))
        }
    }

    /// Ends that did not confirm since they were last reported.
    fn take_unconfirmed(&self) -> Vec<String> {
        std::mem::take(&mut *self.unconfirmed.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub async fn connect_saved(
        &self,
        live: LiveDatabase,
        owner: (Uuid, u32),
        fields: ProfileFields,
        profiles: &Profiles,
    ) -> Result<WorkbenchContext, String> {
        self.connect_saved_at(live, owner, fields, profiles, None)
            .await
    }

    pub(crate) async fn connect_saved_at(
        &self,
        live: LiveDatabase,
        owner: (Uuid, u32),
        fields: ProfileFields,
        profiles: &Profiles,
        database: Option<&str>,
    ) -> Result<WorkbenchContext, String> {
        self.connect_saved_at_when(live, owner, fields, profiles, database, |_, publish| {
            publish();
            Ok(())
        })
        .await
    }

    pub(crate) async fn connect_saved_when(
        &self,
        live: LiveDatabase,
        owner: (Uuid, u32),
        fields: ProfileFields,
        profiles: &Profiles,
        admit: impl FnOnce(&WorkbenchTarget, Box<dyn FnOnce() + '_>) -> Result<(), String>,
    ) -> Result<WorkbenchContext, String> {
        self.connect_saved_at_when(live, owner, fields, profiles, None, admit)
            .await
    }

    async fn connect_saved_at_when(
        &self,
        live: LiveDatabase,
        owner: (Uuid, u32),
        fields: ProfileFields,
        profiles: &Profiles,
        database: Option<&str>,
        admit: impl FnOnce(&WorkbenchTarget, Box<dyn FnOnce() + '_>) -> Result<(), String>,
    ) -> Result<WorkbenchContext, String> {
        let mut state = self.state.lock().await;
        if matches!(
            *state,
            State::Pending
                | State::Connected(_)
                | State::Mysql(_)
                | State::SqlServer(_)
                | State::Sqlite(_)
                | State::Duckdb(_)
                | State::Analytics(_)
        ) {
            return Err("Disconnect the active database session first.".into());
        }
        let environment = match fields.environment {
            ProfileEnvironment::Development => "Development",
            ProfileEnvironment::Staging => "Staging",
            ProfileEnvironment::Production => "Production",
        };
        let origin = Origin {
            id: owner.0,
            revision: owner.1,
            name: Some(fields.name),
            environment: environment.into(),
            host: datastratum_profiles::canonical_host(&fields.host)
                .ok_or("Invalid database host.")?,
            port: fields.port,
            source: EditorSource::Saved(profiles.clone(), owner, database.map(str::to_owned)),
        };
        let connected = Connected::adopt(
            live,
            origin,
            profiles.directory(),
            self.editor_slots.clone(),
        )
        .await?;
        if database.is_some_and(|database| connected.target.database != database) {
            let _ = connected.close(&self.handles, &self.tables).await;
            return Err("The server opened a different database.".into());
        }
        profiles.run(move |r| r.check_revision(owner)).await?;
        let target = Box::new(connected.target.clone());
        let mut choices = self.duck_choices.lock().await;
        admit(
            &target,
            Box::new(|| {
                choices.reset();
                *state = State::Connected(Box::new(connected));
            }),
        )?;
        Ok(WorkbenchContext::Connected { target })
    }

    async fn check_saved_source(&self, state: &mut State) -> Result<(), String> {
        let source = match &*state {
            State::Mysql(c) => Some((&c.profiles, c.owner)),
            State::SqlServer(c) => Some((&c.source.profiles, c.source.owner)),
            State::Connected(c) => match &c.editors.source {
                EditorSource::Saved(profiles, owner, _) => Some((profiles, *owner)),
                _ => None,
            },
            _ => None,
        };
        if let Some((profiles, owner)) = source
            && !profiles.run(move |r| r.current_revision(owner)).await?
        {
            self.end_closed_session(state, true).await;
        }
        Ok(())
    }
    /// End a session the workbench found closed or changed. An end that did not confirm is
    /// reported at once where the pane shows a message (a launcher session's failure);
    /// for a saved profile, by the next Disconnect or Close of this connection.
    async fn end_closed_session(&self, state: &mut State, changed: bool) {
        let previous = std::mem::replace(state, State::Disconnected);
        let (closed, launcher) = if let State::SqlServer(c) = previous {
            *state = State::ProfileClosed { changed };
            (c.close().await, false)
        } else if let State::Mysql(c) = previous {
            *state = State::ProfileClosed { changed };
            (c.close().await, false)
        } else if let State::Connected(connection) = previous {
            let launcher = !matches!(connection.editors.source, EditorSource::Saved(..));
            *state = if launcher {
                State::Failed("The database session closed.".into())
            } else {
                State::ProfileClosed { changed }
            };
            (
                connection.close(&self.handles, &self.tables).await,
                launcher,
            )
        } else {
            (Ok(()), false)
        };
        if let Err(error) = closed {
            if launcher {
                *state = State::Failed(format!(
                    "The database session closed, and not every session confirmed that it ended. {error}"
                ));
            } else {
                self.unconfirmed
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(format!(
                        "An earlier session of this connection ended without confirmation: {error}"
                    ));
            }
        }
    }
}

impl Connected {
    /// Whether the catalog connection was lost, as opposed to retired on purpose at the
    /// catalog deadline. A lost catalog ends the connection.
    fn lost(&self) -> bool {
        self.metadata.transaction_status() == TransactionStatus::Unknown && !self.metadata.expired()
    }

    async fn close(
        self,
        handles: &EditorHandles,
        tables: &tables::TableHandles,
    ) -> Result<(), String> {
        let id = self.metadata.session_id();
        let (editors, tables) = tokio::join!(handles.close_all(id), tables.close_all(Some(id)));
        let metadata = self.metadata.close().await.map_err(|e| e.to_string());
        let errors: Vec<_> = [editors, tables, metadata]
            .into_iter()
            .filter_map(Result::err)
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" "))
        }
    }

    async fn open(
        mode: ConnectionMode,
        directory: PathBuf,
        slots: Arc<tokio::sync::Semaphore>,
    ) -> Result<Self, String> {
        let source =
            Arc::new(LauncherConnection::from_environment(mode).map_err(|e| e.to_string())?);
        let native = source.connect().await.map_err(|e| e.to_string())?;
        let (name, environment) = match mode {
            ConnectionMode::VerifiedTls => (None, "Unclassified".into()),
            #[cfg(feature = "fixtures")]
            ConnectionMode::LoopbackFixture => {
                let label = match std::env::var("DATASTRATUM_FIXTURE_TARGET").as_deref() {
                    Ok("development") => "Development",
                    Ok("staging") => "Staging",
                    _ => "Local fixture",
                };
                (Some(label.into()), label.into())
            }
        };
        let origin = Origin {
            id: Uuid::new_v4(),
            revision: 1,
            name,
            environment,
            host: source.endpoint.host.clone(),
            port: source.endpoint.port,
            source: EditorSource::Launcher(source),
        };
        Self::adopt(LiveDatabase { session: native }, origin, directory, slots).await
    }

    async fn adopt(
        live: LiveDatabase,
        origin: Origin,
        directory: PathBuf,
        slots: Arc<tokio::sync::Semaphore>,
    ) -> Result<Self, String> {
        let mut native = live.session;
        let (database, schema, server_version) = server_identity(&mut native).await?;
        let transaction = match native.transaction_status() {
            TransactionStatus::Idle => "Idle",
            TransactionStatus::Active => "Active",
            TransactionStatus::Failed => "Failed",
            TransactionStatus::Unknown => "Unknown",
        };
        let results_directory = directory.clone();
        let activity = tokio::task::spawn_blocking(move || {
            let mut create = fs::DirBuilder::new();
            create.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                create.mode(0o700);
            }
            create
                .create(&directory)
                .map_err(|_| "Could not open private desktop state.")?;
            Journal::open(&directory.join("activity.sqlite"))
                .map(Activity::new)
                .map_err(|_| "Could not open the desktop activity journal.")
        })
        .await
        .map_err(|_| "The desktop activity worker stopped.")??;
        let metadata = MetadataSession::new(native, origin.id, origin.revision, activity.clone())
            .await
            .map_err(|e| e.to_string())?
            .with_read_deadline(CATALOG_DEADLINE);
        let target = WorkbenchTarget {
            mysql_identity: None,
            mysql_username: None,
            key_username: None,
            connection_id: origin.id.to_string(),
            connection_revision: origin.revision,
            environment_launched: matches!(&origin.source, EditorSource::Launcher(_)),
            session_id: metadata.session_id().to_string(),
            connection_name: origin.name.unwrap_or_else(|| database.clone()),
            environment: origin.environment,
            database,
            schema,
            host: origin.host,
            port: origin.port,
            engine: format!("PostgreSQL {server_version}"),
            transaction: transaction.into(),
        };
        crate::usage_statistics::connected(
            datastratum_core::UsageEngine::Postgresql,
            Some(&server_version),
        );
        Ok(Self {
            target,
            metadata,
            administration: Default::default(),
            smoke_objects: Vec::new(),
            editors: EditorRegistry::new(
                origin.source,
                origin.id,
                origin.revision,
                activity,
                &results_directory,
                slots,
            ),
        })
    }
}

async fn server_identity(native: &mut Session) -> Result<(String, String, String), String> {
    let mut identity = None;
    let sql = "SELECT pg_catalog.current_database()::pg_catalog.text, coalesce(pg_catalog.current_schema()::pg_catalog.text, ''), \
               pg_catalog.split_part(pg_catalog.current_setting('server_version'), ' ', 1)";
    native
        .operation()
        .map_err(|e| e.to_string())?
        .run(sql, &[], PageLimits::default(), |event| {
            if let Event::Page(page) = event
                && let [row] = page.rows.as_slice()
                && let [
                    Value::Text(database),
                    Value::Text(schema),
                    Value::Text(version),
                ] = row.as_slice()
            {
                identity = Some((database.clone(), schema.clone(), version.clone()));
            }
            ready(Ok(()))
        })
        .await
        .map_err(|e| e.to_string())?;
    identity.ok_or_else(|| "The database did not identify its current session.".into())
}

/// A backup reads through the saved profile's own catalog session. A launcher
/// connection, a different session or one whose transaction state is unknown is refused.
fn saved_backup_source<T>(
    saved: Option<T>,
    same_session: bool,
    status: TransactionStatus,
) -> Result<T, String> {
    match saved {
        Some(source) if same_session && status != TransactionStatus::Unknown => Ok(source),
        _ => Err("Reopen the database through its saved PostgreSQL profile.".into()),
    }
}

#[cfg(test)]
mod backup_source_tests {
    use super::{TransactionStatus, saved_backup_source};

    const REFUSAL: &str = "Reopen the database through its saved PostgreSQL profile.";

    // Covers the three-input check only. Mapping a launcher connection to
    // `None` and reading the live session happen in `Workbench::backup_source`,
    // which needs a PostgreSQL fixture and is not exercised here.
    #[test]
    fn backup_source_check_accepts_only_the_saved_session_in_a_known_state() {
        assert_eq!(
            saved_backup_source(Some("saved"), true, TransactionStatus::Idle),
            Ok("saved")
        );
        for (saved, same_session, status) in [
            (None, true, TransactionStatus::Idle),
            (Some("saved"), false, TransactionStatus::Idle),
            (Some("saved"), true, TransactionStatus::Unknown),
        ] {
            assert_eq!(
                saved_backup_source(saved, same_session, status),
                Err(REFUSAL.to_string())
            );
        }
    }
}

#[cfg(all(test, feature = "fixtures"))]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires a restricted DataStratum PostgreSQL fixture reader"]
    async fn editor_tabs_are_bound_to_the_current_catalog_and_native_session() {
        use datastratum_core::{EditorScope, EditorState};
        let temp = tempfile::tempdir().unwrap();
        let host = Workbench::new(Some((ConnectionMode::LoopbackFixture, temp.path().into())));
        let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
            panic!("fixture catalog")
        };
        let catalog = Uuid::parse_str(&target.session_id).unwrap();
        let mut sessions = Vec::new();
        let mut pids = Vec::new();
        for _ in 0..2 {
            let opened = host.open_editor(catalog).await.unwrap();
            let id = Uuid::parse_str(&opened.editor_id).unwrap();
            assert_ne!(id, catalog);
            assert_eq!(opened.connection_id, target.connection_id);
            assert!(host.editor(Uuid::new_v4(), id).await.is_err());
            let editor = host.editor(catalog, id).await.unwrap();
            let request = Uuid::new_v4();
            editor
                .start(
                    None,
                    request,
                    "SELECT pg_backend_pid(); SELECT 9007199254740993::bigint;".into(),
                    0,
                    0,
                    EditorScope::All,
                )
                .await
                .unwrap();
            let batch = tokio::time::timeout(std::time::Duration::from_secs(6), async {
                loop {
                    if let Some(b) = editor.peek().batch
                        && !b.active
                    {
                        break b;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(batch.statements.len(), 2);
            assert!(
                batch
                    .statements
                    .iter()
                    .all(|s| s.state == EditorState::Completed)
            );
            let first = editor.page(request, 0, 0).await.unwrap();
            pids.push(first.page.rows[0][0].clone());
            let second = editor.page(request, 1, 0).await.unwrap();
            assert_eq!(
                second.page.rows[0],
                [Value::Int64("9007199254740993".into())]
            );
            sessions.push(id);
        }
        assert_ne!(pids[0], pids[1]);
        assert!(host.close_editor(catalog, Uuid::new_v4()).await.is_err());
        host.close_editor(catalog, sessions[0]).await.unwrap();
        assert!(host.editor(catalog, sessions[0]).await.is_err());
        host.disconnect(Uuid::parse_str(&target.connection_id).unwrap(), catalog)
            .await
            .unwrap();
        assert!(host.editor(catalog, sessions[1]).await.is_err());
        assert!(host.open_editor(catalog).await.is_err());
    }

    #[tokio::test]
    #[ignore = "requires a restricted DataStratum PostgreSQL fixture reader"]
    async fn editor_can_cancel_and_close_while_the_catalog_is_busy() {
        use datastratum_core::EditorScope;
        use std::time::Duration;
        let temp = tempfile::tempdir().unwrap();
        let host = Workbench::new(Some((ConnectionMode::LoopbackFixture, temp.path().into())));
        let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
            panic!("fixture catalog")
        };
        let catalog = Uuid::parse_str(&target.session_id).unwrap();
        let id = Uuid::parse_str(&host.open_editor(catalog).await.unwrap().editor_id).unwrap();
        let request = Uuid::new_v4();
        host.editor(catalog, id)
            .await
            .unwrap()
            .start(
                None,
                request,
                "SELECT pg_sleep(15); SELECT 2".into(),
                0,
                0,
                EditorScope::All,
            )
            .await
            .unwrap();
        let catalog_guard = host.state.lock().await;
        assert!(host.attached_editor(Uuid::new_v4(), id).is_err());
        let editor = host.attached_editor(catalog, id).unwrap();
        assert!(
            editor
                .cancel(request)
                .await
                .unwrap()
                .batch
                .unwrap()
                .cancel_requested
        );
        tokio::time::timeout(Duration::from_secs(5), host.close_editor(catalog, id))
            .await
            .expect("independent editor close")
            .unwrap();
        assert!(host.attached_editor(catalog, id).is_err());
        drop(catalog_guard);
        let _ = host.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "requires a restricted DataStratum PostgreSQL fixture reader"]
    async fn disconnect_reports_an_editor_retirement_failure_and_releases_the_catalog() {
        let temp = tempfile::tempdir().unwrap();
        let host = Workbench::new(Some((ConnectionMode::LoopbackFixture, temp.path().into())));
        let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
            panic!("fixture catalog")
        };
        let catalog = Uuid::parse_str(&target.session_id).unwrap();
        let editor = host.open_editor(catalog).await.unwrap();
        let leases = temp.path().join("activity.sqlite.sessions");
        // Remove only this test's temporary editor record to inject a retirement failure.
        fs::remove_file(leases.join(&editor.editor_id)).unwrap();
        let error = host
            .disconnect(Uuid::parse_str(&target.connection_id).unwrap(), catalog)
            .await
            .unwrap_err();
        assert!(error.contains("1 SQL tab"));
        assert!(!leases.join(catalog.to_string()).exists());
        assert!(!host.has_active(None).await);
    }

    #[tokio::test]
    #[ignore = "requires a restricted DataStratum PostgreSQL fixture reader"]
    async fn shell_only_pages_the_bound_readers_schema() {
        let temp = tempfile::tempdir().unwrap();
        let host = Workbench::new(Some((ConnectionMode::LoopbackFixture, temp.path().into())));
        let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
            panic!("fixture session must be connected");
        };
        assert_eq!(target.database, "datastratum_fixture");
        assert_eq!(target.schema, "public");
        assert_eq!(target.transaction, "Idle");
        assert!(
            host.objects("a different session", &target.schema, None, 2, false)
                .await
                .is_err()
        );
        assert!(
            host.objects(&target.session_id, "pg_catalog", None, 2, false)
                .await
                .is_err()
        );
        assert!(
            host.objects(&target.session_id, &target.schema, None, 501, false)
                .await
                .is_err()
        );
        let first = host
            .objects(&target.session_id, &target.schema, None, 2, true)
            .await
            .unwrap();
        let next = host
            .objects(
                &target.session_id,
                &target.schema,
                first.next_after.as_deref(),
                2,
                true,
            )
            .await
            .unwrap();
        assert_eq!(first.context.session_id, target.session_id);
        assert_eq!(first.context.connection_id, target.connection_id);
        assert!(first.objects[1].name < next.objects[0].name);
        assert!(
            host.confirms_rendered_object(&target.session_id, &first.objects[0].name)
                .await
        );
        let _ = host.close().await;
        assert_eq!(
            host.context(false).await.unwrap(),
            WorkbenchContext::Disconnected
        );
        assert!(
            host.objects(&target.session_id, &target.schema, None, 2, false)
                .await
                .is_err()
        );
    }
}
