mod sample;

use super::{State, Workbench};
use crate::{MongoBrowser, export_picker, profiles::Profiles};
use datastratum_core::{
    SqliteFileAccess as Access, SqliteFileChoice, SqliteFileError, SqliteFileErrorKind as Kind,
    SqliteFileIntent as Intent, SqliteFileReceipt, WorkbenchContext,
};
use datastratum_sqlite as driver;
use std::{
    collections::VecDeque,
    ffi::OsStr,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

fn error(kind: Kind, message: &str) -> SqliteFileError {
    SqliteFileError {
        kind,
        message: message.into(),
        code: None,
        symbol: None,
    }
}
fn stale() -> SqliteFileError {
    error(
        Kind::Stale,
        "This selection or session has ended. Choose the file again.",
    )
}
fn busy() -> SqliteFileError {
    error(
        Kind::Busy,
        "Disconnect the active database session before opening this file.",
    )
}
fn unavailable() -> SqliteFileError {
    error(
        Kind::Unavailable,
        "The native SQLite worker could not complete this request.",
    )
}
pub(super) fn from_driver(cause: driver::Error) -> SqliteFileError {
    use driver::Failure;
    let kind = match cause.kind {
        Failure::Changed => Kind::Replaced,
        Failure::CreateUncertain => Kind::Uncertain,
        Failure::Invalid => Kind::Invalid,
        Failure::Missing => Kind::Missing,
        Failure::Occupied => Kind::Occupied,
        Failure::Permission => Kind::Permission,
        Failure::Protected => Kind::Protected,
        Failure::MultipleLinks | Failure::Unavailable => Kind::Unavailable,
    };
    let symbol = cause.code.and_then(|code| {
        Some(
            match code {
                5 => "SQLITE_BUSY",
                6 => "SQLITE_LOCKED",
                8 => "SQLITE_READONLY",
                10 => "SQLITE_IOERR",
                11 => "SQLITE_CORRUPT",
                14 => "SQLITE_CANTOPEN",
                26 => "SQLITE_NOTADB",
                _ => return None,
            }
            .to_owned(),
        )
    });
    SqliteFileError {
        kind,
        message: cause.to_string(),
        code: cause.code,
        symbol,
    }
}

// Ordinary picker names are displayed verbatim. Quoted OS strings preserve
// otherwise unrepresentable bytes or code units and escape literal quotes.
pub(super) fn display_name(name: &OsStr) -> String {
    match name.to_str() {
        Some(text) if !text.starts_with('"') && !text.chars().any(char::is_control) => {
            text.to_owned()
        }
        _ => format!("{name:?}"),
    }
}

struct PickedFile {
    choice: SqliteFileChoice,
    selection: driver::Selection,
}

#[derive(Default)]
pub(super) struct Choices(VecDeque<PickedFile>);

impl Choices {
    pub(super) fn release_pins(&mut self) {
        // Create reservations have no open source file and can still report an
        // occupied destination if another open/create wins while they are pending.
        self.0.retain(|f| f.choice.intent == Intent::Create);
    }
}

pub(super) struct LocalSession {
    pub(super) receipt: Box<SqliteFileReceipt>,
    pub(super) file: Arc<Mutex<driver::Session>>,
    pub(super) catalog: Option<super::sqlite_catalog::Listed>,
    pub(super) explorer_catalog: Option<super::sqlite_catalog::Listed>,
    pub(super) editors: super::sqlite_editors::Editors,
    pub(super) tables: super::sqlite_tables::Tables,
    sample: Option<sample::Storage>,
}

impl LocalSession {
    async fn status(&self) -> Result<(), SqliteFileError> {
        let file = self.file.clone();
        tokio::task::spawn_blocking(move || {
            file.lock()
                .map_err(|_| unavailable())?
                .status()
                .map_err(from_driver)
        })
        .await
        .map_err(|_| unavailable())?
    }

    pub(super) async fn close(self) -> Result<(), SqliteFileError> {
        self.tables.retire();
        let (editors, tables) = tokio::join!(self.editors.close_all(), self.tables.close_all());
        let tabs = editors.and(tables);
        let clean_sample = tabs.is_ok();
        let closed = tokio::task::spawn_blocking(move || {
            let session = Arc::try_unwrap(self.file)
                .map_err(|_| unavailable())?
                .into_inner()
                .map_err(|_| unavailable())?;
            session.close().map_err(from_driver)?;
            if clean_sample && let Some(sample) = self.sample {
                sample.clean()?;
            }
            Ok::<_, SqliteFileError>(())
        })
        .await
        .map_err(|_| unavailable())?;
        closed?;
        tabs.map_err(|message| error(Kind::Unavailable, &message))
    }
}

// Workbench holds its state lock while validating, retiring, and reporting a session.
pub(super) async fn context(state: &mut State) -> Option<WorkbenchContext> {
    if let State::Sqlite(current) = state {
        let receipt = current.receipt.clone();
        match current.status().await {
            Ok(()) => return Some(WorkbenchContext::Sqlite { receipt }),
            Err(error) => {
                if let State::Sqlite(old) =
                    std::mem::replace(state, State::SqliteClosed(receipt, error))
                {
                    let _ = old.close().await;
                }
            }
        }
    }
    if let State::SqliteClosed(receipt, error) = state {
        Some(WorkbenchContext::SqliteClosed {
            receipt: receipt.clone(),
            error: error.clone(),
        })
    } else {
        None
    }
}

impl Workbench {
    #[cfg(test)]
    pub(crate) async fn sqlite_sample_test_path(&self) -> PathBuf {
        let state = self.state.lock().await;
        let State::Sqlite(sample) = &*state else {
            panic!("no sample session");
        };
        assert!(sample.receipt.sample);
        sample.file.lock().unwrap().path().to_owned()
    }

    // Only the platform chooser and native tests supply a filesystem path.
    pub(crate) async fn capture_sqlite_file(
        &self,
        path: PathBuf,
        private_dir: PathBuf,
        intent: Intent,
    ) -> Result<SqliteFileChoice, SqliteFileError> {
        let state = self.state.clone().lock_owned().await;
        if matches!(
            *state,
            State::Sqlite(_) | State::Duckdb(_) | State::Analytics(_)
        ) {
            return Err(busy());
        }
        let (selection, _state) = tokio::task::spawn_blocking(move || {
            let selected = std::path::absolute(private_dir)
                .map_err(driver::Error::from)
                .and_then(|private| {
                    driver::Selection::capture(
                        &path,
                        &private,
                        match intent {
                            Intent::Open => driver::Intent::Open,
                            Intent::Create => driver::Intent::Create,
                        },
                    )
                });
            (selected, state)
        })
        .await
        .map_err(|_| unavailable())?;
        let selection = selection.map_err(from_driver)?;
        let path = selection.path();
        let choice = SqliteFileChoice {
            selection_id: Uuid::new_v4().to_string(),
            intent,
            name: display_name(path.file_name().ok_or_else(stale)?),
            path: display_name(path.as_os_str()),
        };
        let mut registry = self.file_choices.lock().await;
        if registry.0.len() == 8 {
            registry.0.pop_front();
        }
        registry.0.push_back(PickedFile {
            choice: choice.clone(),
            selection,
        });
        Ok(choice)
    }

    async fn admit_sqlite_file(
        &self,
        selection_id: String,
        access: Access,
        request_id: String,
    ) -> Result<WorkbenchContext, SqliteFileError> {
        Uuid::parse_str(&request_id).map_err(|_| stale())?;
        let mut state = self.state.clone().lock_owned().await;
        if let Some(receipt) = match &*state {
            State::Sqlite(c) => Some(&c.receipt),
            State::SqliteClosed(receipt, _) => Some(receipt),
            _ => None,
        } && receipt.request_id == request_id
        {
            if receipt.sample || receipt.selection_id != selection_id || receipt.access != access {
                return Err(stale());
            }
            return context(&mut state).await.ok_or_else(stale);
        }
        if matches!(
            *state,
            State::Sqlite(_)
                | State::Duckdb(_)
                | State::Analytics(_)
                | State::Pending
                | State::Connected(_)
                | State::Mysql(_)
                | State::SqlServer(_)
        ) {
            return Err(busy());
        }
        let mut choices = self.file_choices.lock().await;
        let index = choices
            .0
            .iter()
            .position(|f| f.choice.selection_id == selection_id)
            .ok_or_else(stale)?;
        let picked = choices.0.remove(index).ok_or_else(stale)?;
        let created = picked.choice.intent == Intent::Create;
        if created && access != Access::ReadWrite {
            return Err(error(
                Kind::Permission,
                "Creating a database requires read and write access.",
            ));
        }
        let native_access = match access {
            Access::ReadOnly => driver::Access::ReadOnly,
            Access::ReadWrite => driver::Access::ReadWrite,
        };
        // Dropping another grant to this inode after SQLite starts can release
        // process-owned POSIX locks. Revoke every other pin before native open.
        choices.release_pins();
        self.duck_choices.lock().await.reset();
        let (opened, picked, mut state) = tokio::task::spawn_blocking(move || {
            (picked.selection.open(native_access), picked, state)
        }).await.map_err(|_| if created {
            error(Kind::Uncertain, "Inspect the destination through Open existing to check whether the database was created.")
        } else { unavailable() })?;
        let file = match opened {
            Ok(file) => file,
            Err(cause) => {
                let issue = from_driver(cause);
                if !created && issue.kind == Kind::Permission {
                    choices.0.push_back(picked);
                }
                return Err(issue);
            }
        };
        let receipt = Box::new(SqliteFileReceipt {
            session_id: Uuid::new_v4().to_string(),
            selection_id,
            request_id,
            name: picked.choice.name,
            path: picked.choice.path,
            access: match file.access() {
                driver::Access::ReadOnly => Access::ReadOnly,
                driver::Access::ReadWrite => Access::ReadWrite,
            },
            sqlite_version: file.version().to_owned(),
            size_bytes: file.size_at_open().to_string(),
            created,
            sample: false,
        });
        *state = State::Sqlite(Box::new(LocalSession {
            receipt: receipt.clone(),
            file: Arc::new(Mutex::new(file)),
            catalog: None,
            explorer_catalog: None,
            editors: Default::default(),
            tables: Default::default(),
            sample: None,
        }));
        crate::usage_statistics::connected(
            datastratum_core::UsageEngine::Sqlite,
            Some(&receipt.sqlite_version),
        );
        Ok(WorkbenchContext::Sqlite { receipt })
    }
}

#[tauri::command]
pub(crate) async fn sqlite_sample_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    mongo: crate::workspaces::Scoped<MongoBrowser>,
    request_id: String,
) -> Result<WorkbenchContext, SqliteFileError> {
    let request = Uuid::parse_str(&request_id).map_err(|_| stale())?;
    let request_id = request.to_string();
    let _action = workbench.profile_action(&profiles.actions).await;
    let _route = mongo.route.lock().await;
    if workbench.workspace().is_closing() || workbench.workspace().is_database_target() {
        return Err(stale());
    }
    if mongo.has_active(None).await || workbench.keys.has_active(None).await {
        return Err(busy());
    }
    let mut state = workbench.state.clone().lock_owned().await;
    match &*state {
        State::Sqlite(current)
            if current.receipt.sample && current.receipt.request_id == request_id =>
        {
            return context(&mut state).await.ok_or_else(stale);
        }
        State::Disconnected
        | State::ProfileClosed { .. }
        | State::DuckdbClosed(..)
        | State::SqliteClosed(..)
        | State::Failed(_) => {}
        _ => return Err(busy()),
    }
    let mut openings = workbench.sqlite_sample_opens.lock().await;
    if openings.contains(&request) {
        return Err(stale());
    }
    if openings.len() >= 65_536 {
        return Err(error(
            Kind::Unavailable,
            "Open a fresh workspace to try another sample database.",
        ));
    }
    workbench.file_choices.lock().await.release_pins();
    workbench.duck_choices.lock().await.reset();
    let private = profiles.directory();
    let (file, storage) = tokio::task::spawn_blocking(move || sample::open(&private))
        .await
        .map_err(|_| unavailable())??;
    let receipt = Box::new(SqliteFileReceipt {
        session_id: Uuid::new_v4().to_string(),
        selection_id: Uuid::new_v4().to_string(),
        request_id,
        name: "Sample shop".into(),
        path: String::new(),
        access: Access::ReadWrite,
        sqlite_version: file.version().to_owned(),
        size_bytes: file.size_at_open().to_string(),
        created: true,
        sample: true,
    });
    let mut session = LocalSession {
        receipt: receipt.clone(),
        file: Arc::new(Mutex::new(file)),
        catalog: None,
        explorer_catalog: None,
        editors: Default::default(),
        tables: Default::default(),
        sample: Some(storage),
    };
    if workbench.workspace().is_closing() {
        let _ = session.close().await;
        return Err(stale());
    }
    mongo.selected_other().await;
    workbench.keys.selected_other().await;
    if workbench.workspace().is_closing() {
        let _ = session.close().await;
        return Err(stale());
    }
    if let Some(storage) = &mut session.sample {
        storage.admitted();
    }
    openings.insert(request);
    *state = State::Sqlite(Box::new(session));
    drop(state);
    if workbench.workspace().is_closing() {
        return Err(stale());
    }
    crate::usage_statistics::connected(
        datastratum_core::UsageEngine::Sqlite,
        Some(&receipt.sqlite_version),
    );
    Ok(WorkbenchContext::Sqlite { receipt })
}

#[tauri::command]
pub(crate) async fn sqlite_file_pick(
    window: tauri::WebviewWindow,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    intent: Intent,
) -> Result<Option<SqliteFileChoice>, SqliteFileError> {
    let _action = workbench.profile_action(&profiles.actions).await;
    if matches!(
        *workbench.state.lock().await,
        State::Sqlite(_) | State::Duckdb(_) | State::Analytics(_)
    ) {
        return Err(busy());
    }
    match export_picker::choose_sqlite(window, intent)
        .await
        .map_err(|s| error(Kind::Unavailable, &s))?
    {
        Some(path) => workbench
            .capture_sqlite_file(path, profiles.directory(), intent)
            .await
            .map(Some),
        None => Ok(None),
    }
}

#[tauri::command]
pub(crate) async fn sqlite_file_forget(
    workbench: crate::workspaces::Scoped<Workbench>,
    selection_id: String,
) -> Result<(), SqliteFileError> {
    workbench
        .file_choices
        .lock()
        .await
        .0
        .retain(|f| f.choice.selection_id != selection_id);
    Ok(())
}

#[tauri::command]
pub(crate) async fn sqlite_file_admit(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    mongo: crate::workspaces::Scoped<MongoBrowser>,
    selection_id: String,
    access: Access,
    request_id: String,
) -> Result<WorkbenchContext, SqliteFileError> {
    let _action = workbench.profile_action(&profiles.actions).await;
    if workbench.workspace().is_closing() {
        return Err(stale());
    }
    let _route = mongo.route.lock().await;
    if mongo.has_active(None).await || workbench.keys.has_active(None).await {
        return Err(busy());
    }
    let result = workbench
        .admit_sqlite_file(selection_id, access, request_id)
        .await;
    if let Some(message) = workbench.closed_meanwhile().await {
        return Err(error(Kind::Stale, &message));
    }
    let result = result?;
    mongo.selected_other().await;
    workbench.keys.selected_other().await;
    Ok(result)
}

#[tauri::command]
pub(crate) async fn sqlite_file_disconnect(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    mongo: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
) -> Result<WorkbenchContext, SqliteFileError> {
    let _action = workbench.profile_action(&profiles.actions).await;
    let _route = mongo.route.lock().await;
    let mut state = workbench.state.lock().await;
    match &*state {
        State::Sqlite(c) if c.receipt.session_id == session_id => {}
        State::SqliteClosed(r, _) if r.session_id == session_id => {}
        _ => return Err(stale()),
    }
    if let State::Sqlite(session) = std::mem::replace(&mut *state, State::Disconnected) {
        session.close().await?;
    }
    Ok(WorkbenchContext::Disconnected)
}
