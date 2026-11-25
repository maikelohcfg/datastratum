use super::{State, Workbench};
use crate::{profile_network::LiveDatabase, profiles::Profiles, tunnel::Tunnel};
use datastratum_application::{
    Activity,
    connection::LauncherConnection,
    editor::{Editor, EditorGuard, EditorResults},
};
use datastratum_core::{EditorCloseError, EditorSnapshot};
use std::{
    collections::HashMap,
    path::Path,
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
    Saved(Profiles, (Uuid, u32)),
}

impl EditorSource {
    pub(super) async fn open(&self) -> Result<LiveDatabase, String> {
        match self {
            Self::Launcher(source) => Ok(LiveDatabase {
                session: source.connect().await.map_err(|e| e.to_string())?,
                tunnel: None,
            }),
            Self::Saved(profiles, owner) => {
                let owner = *owner;
                let material = profiles.run(move |r| r.saved_material(owner)).await?;
                material
                    .connect(None)
                    .await
                    .map_err(|error| match error.sqlstate {
                        Some(code) => format!("{} (SQLSTATE {code})", error.message),
                        None => error.message,
                    })
            }
        }
    }

    pub(super) fn revision_guard(&self) -> Option<EditorGuard> {
        let Self::Saved(profiles, owner) = self else {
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

struct OpenEditor {
    service: Editor,
    // These outlive the native session and every operation on it.
    _tunnel: Option<Tunnel>,
    _slot: OwnedSemaphorePermit,
}

impl OpenEditor {
    async fn close(&self) -> Result<(), String> {
        self.service.close().await.map_err(|e| e.to_string())
    }
}

pub(super) struct EditorRegistry {
    pub(super) source: EditorSource,
    connection: Uuid,
    revision: u32,
    activity: Activity,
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
}

impl EditorRegistry {
    pub(super) fn new(
        source: EditorSource,
        connection: Uuid,
        revision: u32,
        activity: Activity,
        directory: &Path,
    ) -> Self {
        Self {
            source,
            connection,
            revision,
            activity,
            results: EditorResults::new(directory),
            slots: Arc::new(Semaphore::new(20)),
        }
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

    pub(super) async fn close_all(&self, catalog: Uuid) -> Result<(), String> {
        let mut closing = JoinSet::new();
        {
            let mut handles = self.0.lock().expect("editor handles");
            for (_, editor) in handles.extract_if(|(owner, _), _| *owner == catalog) {
                closing.spawn(async move { editor.close().await });
            }
        }
        let mut failures = 0;
        while let Some(outcome) = closing.join_next().await {
            if !matches!(outcome, Ok(Ok(()))) {
                failures += 1;
            }
        }
        if failures > 0 {
            return Err(format!(
                "Could not confirm shutdown and activity recording for {failures} SQL tab(s). Verify outstanding work before retrying."
            ));
        }
        Ok(())
    }
}

impl Workbench {
    pub(super) async fn current_editors<'a>(
        &self,
        state: &'a mut State,
        catalog: Uuid,
    ) -> Result<&'a mut EditorRegistry, String> {
        self.check_saved_source(state).await?;
        if let State::Connected(connected) = state
            && connected.metadata.transaction_status()
                == datastratum_postgres::TransactionStatus::Unknown
        {
            self.end_closed_session(state, false).await;
        }
        match state {
            State::Connected(connected) if connected.metadata.session_id() == catalog => Ok(&mut connected.editors),
            _ => Err("This tab belongs to a closed connection. Reopen the connection to start a new tab.".into()),
        }
    }

    pub(super) async fn reserve_tab(&self, catalog: Uuid) -> Result<OpeningTab, String> {
        let mut state = self.state.lock().await;
        let registry = self.current_editors(&mut state, catalog).await?;
        let slot = registry
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| "Close an existing SQL or Data tab before opening another.")?;
        Ok(OpeningTab {
            source: registry.source.clone(),
            connection: registry.connection,
            revision: registry.revision,
            activity: registry.activity.clone(),
            results: registry.results.clone(),
            slot,
        })
    }

    pub async fn open_editor(&self, catalog: Uuid) -> Result<EditorSnapshot, String> {
        let OpeningTab {
            source,
            connection,
            revision,
            activity,
            results,
            slot,
        } = self.reserve_tab(catalog).await?;
        let live = source.open().await?;
        let editor = match source.revision_guard() {
            Some(guard) => {
                Editor::new_guarded(live.session, connection, revision, activity, results, guard)
                    .await
            }
            None => Editor::new(live.session, connection, revision, activity, results).await,
        }
        .map_err(|e| e.to_string())?;
        let mut state = self.state.lock().await;
        if let Err(error) = self.current_editors(&mut state, catalog).await {
            drop(state);
            let _ = editor.close().await;
            return Err(error);
        }
        let snapshot = editor.peek();
        self.handles.0.lock().expect("editor handles").insert(
            (catalog, editor.editor_id()),
            Arc::new(OpenEditor {
                service: editor,
                _tunnel: live.tunnel,
                _slot: slot,
            }),
        );
        Ok(snapshot)
    }

    pub async fn editor(&self, catalog: Uuid, id: Uuid) -> Result<Editor, String> {
        let mut state = self.state.lock().await;
        self.current_editors(&mut state, catalog).await?;
        self.attached_editor(catalog, id)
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
