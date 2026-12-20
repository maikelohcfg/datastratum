mod lazy;
use super::{State, Workbench, builder::LibraryStamp};
use crate::{profile_network::LiveDatabase, profiles::Profiles};
use datastratum_application::{
    Activity,
    connection::LauncherConnection,
    drafts::PrivateDrafts,
    editor::{Editor, EditorConnection, EditorGuard, EditorResults},
    history::QueryHistory,
    table::TableTab,
};
use datastratum_core::{
    BuilderEditor, BuilderQuery, EditorCloseError, EditorSnapshot, PrivateDraftError,
    PrivateDraftErrorKind,
};
use datastratum_postgres::table::BuilderCatalog;
use std::{
    collections::HashMap,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    task::JoinSet,
};
use uuid::Uuid;

#[derive(Clone)]
pub(super) enum EditorSource {
    Launcher(Arc<LauncherConnection>),
    Saved(Profiles, (Uuid, u32), Option<String>),
}

pub(super) struct ConnectionFailure {
    pub message: String,
    pub sqlstate: Option<String>,
}

impl EditorSource {
    fn journal_owner(&self, profile: Uuid) -> Uuid {
        match self {
            Self::Saved(_, _, Some(database)) => database_journal_owner(profile, database),
            // The original database keeps its existing history consent and private drafts.
            _ => profile,
        }
    }

    pub(super) async fn open(&self) -> Result<LiveDatabase, String> {
        self.open_with_diagnostic().await.map_err(|e| e.message)
    }

    pub(super) async fn open_with_diagnostic(&self) -> Result<LiveDatabase, ConnectionFailure> {
        match self {
            Self::Launcher(source) => Ok(LiveDatabase {
                session: source.connect().await.map_err(|e| ConnectionFailure {
                    sqlstate: match &e {
                        datastratum_application::connection::ConnectError::Database(
                            datastratum_postgres::Error::Database { sqlstate, .. },
                        ) => Some(sqlstate.clone()),
                        _ => None,
                    },
                    message: e.to_string(),
                })?,
            }),
            Self::Saved(profiles, owner, database) => {
                let owner = *owner;
                let database = database.clone();
                let material = profiles
                    .run(move |r| match database {
                        Some(database) => r.saved_material_for_database(owner, &database),
                        None => r.saved_material(owner),
                    })
                    .await
                    .map_err(|message| ConnectionFailure {
                        message,
                        sqlstate: None,
                    })?;
                #[cfg(test)]
                let ca = profiles.fixture_ca();
                #[cfg(not(test))]
                let ca = None;
                material
                    .connect(ca)
                    .await
                    .map_err(|error| ConnectionFailure {
                        message: match &error.sqlstate {
                            Some(code) => format!("{} (SQLSTATE {code})", error.message),
                            None => error.message,
                        },
                        sqlstate: error.sqlstate,
                    })
            }
        }
    }

    pub(super) fn revision_guard(&self) -> Option<EditorGuard> {
        let Self::Saved(profiles, owner, _) = self else {
            return None;
        };
        let profiles = profiles.clone();
        let owner = *owner;
        Some(Arc::new(move || {
            let profiles = profiles.clone();
            Box::pin(async move { profiles.run(move |r| r.check_revision(owner)).await })
        }))
    }
}

fn database_journal_owner(profile: Uuid, database: &str) -> Uuid {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"datastratum/database-journal/v1");
    hash.update(profile.as_bytes());
    hash.update(database.as_bytes());
    let digest = hash.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

struct OpenEditor {
    lazy: Option<Arc<lazy::Request>>,
    service: Editor,
    builder_catalog: Option<Arc<BuilderCatalog>>,
    adopted: AtomicBool,
    // These outlive the native session and every operation on it.
    _slot: OwnedSemaphorePermit,
}

impl OpenEditor {
    async fn close(&self) -> Result<(), String> {
        self.service.close().await.map_err(|e| e.to_string())
    }
}

impl super::page_editors::PageEditor for OpenEditor {
    fn begin_close(&self) {
        self.service.begin_close();
    }

    fn close_rest(self: Arc<Self>) -> super::page_editors::Closing {
        Box::pin(async move {
            let _ = self.close().await;
        })
    }
}

pub(super) struct EditorRegistry {
    lazy: HashMap<Uuid, Arc<lazy::Request>>,
    pub(super) source: EditorSource,
    connection: Uuid,
    revision: u32,
    pub(super) activity: Activity,
    results: EditorResults,
    slots: Arc<Semaphore>,
}

pub(super) struct OpeningTab {
    pub source: EditorSource,
    pub connection: Uuid,
    pub revision: u32,
    pub activity: Activity,
    pub results: EditorResults,
    pub slot: OwnedSemaphorePermit,
    /// The page that started the open; see `page_editors`.
    pub page: u64,
}

pub(super) enum DraftSource<'a> {
    External,
    Builder(&'a TableTab, Arc<BuilderCatalog>),
    Library(&'a LibraryStamp),
}

impl EditorRegistry {
    pub(super) fn new(
        source: EditorSource,
        connection: Uuid,
        revision: u32,
        activity: Activity,
        directory: &Path,
        slots: Arc<Semaphore>,
    ) -> Self {
        Self {
            source,
            connection,
            revision,
            activity,
            results: EditorResults::new(directory),
            lazy: HashMap::new(),
            slots,
        }
    }

    pub(super) fn history(&self) -> QueryHistory {
        self.activity
            .query_history(self.source.journal_owner(self.connection), self.revision)
    }

    pub(super) fn private_drafts(&self) -> Result<PrivateDrafts, PrivateDraftError> {
        if !matches!(self.source, EditorSource::Saved(..)) {
            return Err(PrivateDraftError::new(
                PrivateDraftErrorKind::Closed,
                "Connect with a saved profile to keep or recover private drafts.",
            ));
        }
        Ok(self
            .activity
            .private_drafts(self.source.journal_owner(self.connection), self.revision))
    }
}

// Cancellation, observation and retirement must remain available while the
// catalog is blocked on a query or a profile is waiting for the OS keychain.
#[derive(Default)]
pub(super) struct EditorHandles(Mutex<HashMap<(Uuid, Uuid), Arc<OpenEditor>>>);

impl EditorHandles {
    fn get(&self, catalog: Uuid, id: Uuid) -> Option<Arc<OpenEditor>> {
        self.0
            .lock()
            .expect("editor handles")
            .get(&(catalog, id))
            .cloned()
    }

    /// Take every editor a page adopted, from every catalog. A hand-off that no page
    /// has adopted yet stays.
    pub(super) fn take_adopted(&self) -> Vec<(Uuid, Arc<dyn super::page_editors::PageEditor>)> {
        let mut handles = self.0.lock().expect("editor handles");
        handles
            .extract_if(|_, editor| editor.adopted.load(Ordering::Acquire))
            .map(|((_, id), editor)| (id, editor as Arc<dyn super::page_editors::PageEditor>))
            .collect()
    }

    pub(super) async fn close_all(&self, catalog: Uuid) -> Result<(), String> {
        let mut closing = JoinSet::new();
        {
            let mut handles = self.0.lock().expect("editor handles");
            for (_, editor) in handles.extract_if(|(owner, _), _| *owner == catalog) {
                closing.spawn(async move { editor.close().await });
            }
        }
        let mut failures = 0;
        let mut causes = std::collections::BTreeSet::new();
        while let Some(outcome) = closing.join_next().await {
            match outcome {
                Ok(Ok(())) => continue,
                Ok(Err(error)) => causes.insert(error.to_string()),
                Err(_) => causes.insert("A SQL tab's worker stopped.".to_owned()),
            };
            failures += 1;
        }
        if failures > 0 {
            let causes = causes.into_iter().collect::<Vec<_>>().join(" ");
            return Err(format!(
                "{failures} SQL tab(s) did not confirm that they closed. {causes}"
            ));
        }
        Ok(())
    }
}

impl Workbench {
    pub async fn with_private_drafts<T>(
        &self,
        catalog: Uuid,
        editor: Option<Uuid>,
        task: impl AsyncFnOnce(PrivateDrafts) -> Result<T, PrivateDraftError>,
    ) -> Result<T, PrivateDraftError> {
        let mut state = self.state.lock().await;
        let closed = |message| PrivateDraftError::new(PrivateDraftErrorKind::Closed, message);
        let registry = self
            .current_editors(&mut state, catalog)
            .await
            .map_err(closed)?;
        if let Some(id) = editor {
            let entry = self
                .handles
                .get(catalog, id)
                .filter(|entry| entry.adopted.load(Ordering::Acquire))
                .ok_or_else(|| closed("This SQL tab is closed or still opening.".into()))?;
            if let Some(lazy) = &entry.lazy {
                lazy.use_editor()
                    .map_err(|_| closed("This SQL tab is closed or still opening.".into()))?;
            }
        }
        let result = task(registry.private_drafts()?).await?;
        self.current_editors(&mut state, catalog)
            .await
            .map_err(closed)?;
        Ok(result)
    }

    /// Resolve the target from the catalog session. The WebView supplies no
    /// profile ID, revision or filesystem path for reading private history.
    pub async fn with_history<T>(
        &self,
        catalog: Uuid,
        task: impl AsyncFnOnce(datastratum_application::history::QueryHistory) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = self.state.lock().await;
        let registry = self.current_editors(&mut state, catalog).await?;
        let result = task(registry.history()).await?;
        self.current_editors(&mut state, catalog).await?;
        Ok(result)
    }

    pub(super) async fn current_editors<'a>(
        &self,
        state: &'a mut State,
        catalog: Uuid,
    ) -> Result<&'a mut EditorRegistry, String> {
        self.check_saved_source(state).await?;
        if let State::Connected(connected) = state
            && connected.lost()
        {
            self.end_closed_session(state, false).await;
        }
        match state {
            State::Connected(connected) if connected.metadata.session_id() == catalog => Ok(&mut connected.editors),
            _ => Err("This tab belongs to a closed connection. Reopen the connection to start a new tab.".into()),
        }
    }

    pub(super) async fn reserve_tab(&self, catalog: Uuid) -> Result<OpeningTab, String> {
        self.reserve_tab_at(catalog, self.page_editors.page()).await
    }

    /// Reserve a tab for an open that `page` started.
    pub(super) async fn reserve_tab_at(
        &self,
        catalog: Uuid,
        page: u64,
    ) -> Result<OpeningTab, String> {
        let mut state = self.state.lock().await;
        let registry = self.current_editors(&mut state, catalog).await?;
        let slot = registry
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                format!(
                    "All {} PostgreSQL SQL and Data tabs, shared by every open connection, are in use. Close one in any connection before opening another.",
                    crate::workspaces::EDITOR_SLOTS
                )
            })?;
        Ok(OpeningTab {
            source: registry.source.clone(),
            connection: registry.connection,
            revision: registry.revision,
            activity: registry.activity.clone(),
            results: registry.results.clone(),
            slot,
            page,
        })
    }

    pub async fn open_editor(&self, catalog: Uuid) -> Result<EditorSnapshot, String> {
        let opening = self.reserve_tab(catalog).await?;
        let live = opening.source.open().await?;
        self.register_editor(catalog, opening, live, None).await
    }

    pub(crate) async fn open_external_draft(
        &self,
        catalog: Uuid,
        expected: &datastratum_postgres::administration::Identity,
    ) -> Result<EditorSnapshot, String> {
        let opening = self.reserve_tab(catalog).await?;
        let mut live = opening.source.open().await?;
        let observed = datastratum_postgres::administration::identity(&mut live.session)
            .await
            .map_err(|error| match error.sqlstate {
                Some(code) => format!("{} (SQLSTATE {code})", error.message),
                None => error.message,
            })?;
        if &observed != expected {
            return Err("The new SQL session does not match the reviewed database and role. Reconnect and review the source again.".into());
        }
        self.register_editor(catalog, opening, live, Some(DraftSource::External))
            .await
    }

    pub(super) async fn register_editor(
        &self,
        catalog: Uuid,
        opening: OpeningTab,
        live: LiveDatabase,
        draft: Option<DraftSource<'_>>,
    ) -> Result<EditorSnapshot, String> {
        self.register_editor_with_request(catalog, opening, live, draft, None)
            .await
    }
    async fn register_editor_with_request(
        &self,
        catalog: Uuid,
        opening: OpeningTab,
        live: LiveDatabase,
        draft: Option<DraftSource<'_>>,
        lazy: Option<Arc<lazy::Request>>,
    ) -> Result<EditorSnapshot, String> {
        let OpeningTab {
            source,
            connection,
            revision,
            activity,
            results,
            slot,
            page,
        } = opening;
        let editor = match source.revision_guard() {
            Some(guard) => {
                let owner = EditorConnection {
                    profile: connection,
                    journal: source.journal_owner(connection),
                };
                Editor::new_guarded(live.session, owner, revision, activity, results, guard).await
            }
            None => Editor::new(live.session, connection, revision, activity, results).await,
        }
        .map_err(|e| e.to_string())?;
        let mut state = self.state.lock().await;
        let current = match self.current_editors(&mut state, catalog).await {
            Err(message) => Err(message),
            Ok(registry) => match &draft {
                Some(DraftSource::Builder(table, _)) if table.closing() => {
                    Err("The source Data tab closed before the SQL draft opened.".into())
                }
                // Recheck the library entry while registering a fresh database session.
                Some(DraftSource::Library(stamp)) => stamp.verify(registry).await,
                _ => Ok(()),
            },
        };
        if let Err(error) = current {
            drop(state);
            let _ = editor.close().await;
            return Err(error);
        }
        let snapshot = editor.peek();
        let id = editor.editor_id();
        self.page_editors.opened(id).await;
        // A page's own editor is listed for that page's release; a hand-off waits for
        // the page that adopts it.
        let adopted = draft.is_none();
        let entry = Arc::new(OpenEditor {
            lazy,
            service: editor,
            adopted: AtomicBool::new(adopted),
            builder_catalog: match draft {
                Some(DraftSource::Builder(_, captured)) => Some(captured),
                _ => None,
            },
            _slot: slot,
        });
        let list = || {
            self.handles
                .0
                .lock()
                .expect("editor handles")
                .insert((catalog, id), entry.clone());
        };
        let listed = if adopted {
            self.page_editors.admit(page, list)
        } else {
            list();
            true
        };
        if !listed {
            drop(state);
            let _ = entry.close().await;
            return Err(super::page_editors::PAGE_REPLACED.into());
        }
        Ok(snapshot)
    }

    pub(super) async fn recover_builder_editor(
        &self,
        catalog: Uuid,
        id: Uuid,
        query: &BuilderQuery,
    ) -> Result<BuilderEditor, String> {
        let mut state = self.state.lock().await;
        self.current_editors(&mut state, catalog).await?;
        let entry = self
            .handles
            .get(catalog, id)
            .ok_or("The SQL editor is closed.")?;
        let captured = entry
            .builder_catalog
            .as_ref()
            .ok_or("This editor has no query builder draft.")?;
        let sql = captured.compile(query).map_err(|error| error.to_string())?;
        Ok(BuilderEditor {
            editor: entry.service.peek(),
            sql,
        })
    }

    pub async fn editor(&self, catalog: Uuid, id: Uuid) -> Result<Editor, String> {
        let mut state = self.state.lock().await;
        self.current_editors(&mut state, catalog).await?;
        let entry = self
            .handles
            .get(catalog, id)
            .ok_or("The SQL editor is closed.")?;
        if !entry.adopted.load(Ordering::Acquire) {
            return Err("The SQL draft is still opening.".into());
        }
        if let Some(lazy) = &entry.lazy {
            lazy.use_editor()?;
        }
        Ok(entry.service.clone())
    }

    /// Whether the connected server is classified Production, for the editor's
    /// default statement time limit.
    pub async fn production_target(&self) -> bool {
        let state = self.state.lock().await;
        let environment = match &*state {
            State::Connected(c) => &c.target.environment,
            State::Mysql(c) => &c.target.environment,
            State::SqlServer(c) => &c.target.environment,
            _ => return false,
        };
        environment == "Production"
    }

    pub(crate) fn editor_adopted(&self, catalog: Uuid, id: Uuid) -> Option<bool> {
        self.handles
            .get(catalog, id)
            .map(|entry| entry.adopted.load(Ordering::Acquire))
    }

    pub(super) async fn adopt_editor(&self, catalog: Uuid, id: Uuid) -> Result<(), String> {
        let mut state = self.state.lock().await;
        self.current_editors(&mut state, catalog).await?;
        self.mark_editor_adopted(catalog, id)
    }

    pub(crate) fn mark_editor_adopted(&self, catalog: Uuid, id: Uuid) -> Result<(), String> {
        let entry = self
            .handles
            .get(catalog, id)
            .ok_or("The SQL editor is closed.")?;
        entry.adopted.store(true, Ordering::Release);
        Ok(())
    }

    pub fn attached_editor(&self, catalog: Uuid, id: Uuid) -> Result<Editor, String> {
        self.handles
            .get(catalog, id)
            .map(|entry| entry.service.clone())
            .ok_or_else(|| "The SQL editor is closed.".into())
    }

    pub async fn close_editor(&self, catalog: Uuid, id: Uuid) -> Result<(), EditorCloseError> {
        let editor = self
            .handles
            .get(catalog, id)
            .ok_or_else(|| EditorCloseError::Released {
                message: "The SQL tab was already closed.".into(),
            })?;
        let result = editor.close().await;
        self.handles
            .0
            .lock()
            .expect("editor handles")
            .remove(&(catalog, id));
        result.map_err(|message| EditorCloseError::Released { message })
    }
}
