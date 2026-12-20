//! A renderer opening key is separate from the audited native session UUID.
use super::{EditorCloseError, EditorSnapshot, Uuid, Workbench};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::sync::Mutex;

const FRESH: u8 = 0;
const USED: u8 = 1;
const RELEASED: u8 = 2;
const CLOSED: &str = "This SQL tab opening has ended.";
const MAX_REQUESTS: usize = 65_536;

/// Retain terminal opening keys for this catalog session, so a delayed request
/// cannot resurrect an abandoned tab. Acquisition never holds the catalog lock.
#[derive(Default)]
pub(super) struct Request {
    state: AtomicU8,
    result: Mutex<Option<Result<Uuid, String>>>,
}
impl Request {
    pub(super) fn use_editor(&self) -> Result<(), String> {
        match self
            .state
            .compare_exchange(FRESH, USED, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) | Err(USED) => Ok(()),
            _ => Err(CLOSED.into()),
        }
    }
    fn abandon(&self) -> bool {
        !matches!(
            self.state
                .compare_exchange(FRESH, RELEASED, Ordering::AcqRel, Ordering::Acquire),
            Err(USED)
        )
    }
}
fn close_message(error: EditorCloseError) -> String {
    match error {
        EditorCloseError::Released { message } | EditorCloseError::Unconfirmed { message } => {
            message
        }
    }
}
impl Workbench {
    async fn lazy_request(&self, catalog: Uuid, request: Uuid) -> Result<Arc<Request>, String> {
        let mut state = self.state.lock().await;
        let map = &mut self.current_editors(&mut state, catalog).await?.lazy;
        if let Some(entry) = map.get(&request) {
            return Ok(entry.clone());
        }
        if map.len() >= MAX_REQUESTS {
            return Err("This connection reached its SQL tab opening history limit. Reconnect to open another editor.".into());
        }
        let entry = Arc::new(Request::default());
        map.insert(request, entry.clone());
        Ok(entry)
    }

    pub(crate) async fn open_lazy_editor(
        &self,
        catalog: Uuid,
        key: Uuid,
    ) -> Result<EditorSnapshot, String> {
        let page = self.page_editors.page();
        let request = self.lazy_request(catalog, key).await?;
        let mut result = request.result.lock().await;
        if request.state.load(Ordering::Acquire) == RELEASED {
            return Err(CLOSED.into());
        }
        if result.is_none() {
            let opened = async {
                let opening = self.reserve_tab_at(catalog, page).await?;
                let live = opening.source.open().await?;
                let snapshot = self
                    .register_editor_with_request(
                        catalog,
                        opening,
                        live,
                        None,
                        Some(request.clone()),
                    )
                    .await?;
                Ok(Uuid::parse_str(&snapshot.editor_id).expect("native audited editor UUID"))
            }
            .await;
            *result = Some(opened);
        }
        let id = result.as_ref().expect("set above").clone()?;
        // A close arrived while the network connection was being opened.
        if request.state.load(Ordering::Acquire) == RELEASED {
            let closed = self.close_editor(catalog, id).await;
            *result = Some(Err(CLOSED.into()));
            return match closed {
                Ok(()) => Err(CLOSED.into()),
                Err(error) => Err(close_message(error)),
            };
        }
        Ok(self.attached_editor(catalog, id)?.peek())
    }

    pub(crate) async fn release_lazy_editor(
        &self,
        catalog: Uuid,
        key: Uuid,
    ) -> Result<bool, String> {
        let request = self.lazy_request(catalog, key).await?;
        if !request.abandon() {
            return Ok(false);
        }
        let mut result = request.result.lock().await;
        if let Some(Ok(id)) = result.as_ref()
            && self.handles.get(catalog, *id).is_some()
        {
            self.close_editor(catalog, *id)
                .await
                .map_err(close_message)?;
        }
        *result = Some(Err(CLOSED.into()));
        Ok(true)
    }
}

#[cfg(all(test, feature = "fixtures"))]
mod tests {
    use super::*;

    use crate::{editor_commands::test_invoke, profile_fixture, profiles::Profiles};
    use serde_json::json;
    use std::{
        collections::HashSet,
        env, fs,
        time::{Duration, Instant},
    };
    use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

    #[test]
    #[ignore = "run scripts/release/lazy_readers.py on a dedicated PostgreSQL fixture"]
    fn twenty_live_readers_coalesce_retry_and_release_only_unused_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let ca = fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
        let app = mock_builder()
            .manage(crate::workspaces::Workspaces::single_with_mongo(
                Workbench::new(None),
                crate::mongo_browser::MongoBrowser::new(None),
            ))
            .manage(Profiles::with_fixture_ca(dir.path().into(), ca))
            .invoke_handler(tauri::generate_handler![
                crate::editor_commands::editor_open,
                crate::editor_commands::editor_release_open,
                crate::editor_commands::editor_close,
                crate::editor_commands::editor_start,
                crate::editor_commands::editor_peek,
                crate::editor_commands::editor_page
            ])
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let invoke = |cmd, args| test_invoke(&window, cmd, args);
        let host = app.state::<crate::workspaces::Workspaces>().sole();
        let profiles = app.state::<Profiles>();
        let (_, catalog) = block_on(profile_fixture::connect_saved_fixture(
            &host, &profiles, None,
        ));
        let catalog_id = catalog.parse().unwrap();
        let keys: Vec<_> = (0..50).map(|_| Uuid::new_v4()).collect();
        assert!(host.handles.0.lock().unwrap().is_empty());
        let open = |key| invoke("editor_open", json!({"sessionId":catalog,"requestId":key}));
        let release = |key| {
            invoke(
                "editor_release_open",
                json!({"sessionId":catalog,"requestId":key}),
            )
            .unwrap()
        };
        assert_eq!(release(keys[49]), true);
        assert_eq!(open(keys[49]).unwrap_err()["kind"], "rejected");
        let (first, again) = block_on(async {
            tokio::join!(
                host.open_lazy_editor(catalog_id, keys[0]),
                host.open_lazy_editor(catalog_id, keys[0])
            )
        });
        assert_eq!(first.unwrap().editor_id, again.unwrap().editor_id);
        let mut editors = Vec::new();
        for &key in &keys[..20] {
            editors.push(open(key).unwrap()["editorId"].as_str().unwrap().to_owned());
        }
        assert_eq!(editors.iter().collect::<HashSet<_>>().len(), 20);
        assert_eq!(open(keys[20]).unwrap_err()["kind"], "rejected");
        assert_eq!(open(keys[0]).unwrap()["editorId"], editors[0]);
        let sql =
            "SELECT pg_backend_pid() FROM pg_catalog.pg_sleep(4) /* datastratum_lazy_readers */";
        let mut runs = Vec::new();
        for id in &editors {
            let run = Uuid::new_v4();
            runs.push(run);
            invoke("editor_start",json!({"sessionId":catalog,"editorId":id,"requestId":run,"source":sql,"start":0,"end":0,"scope":"all"})).unwrap();
        }
        assert_eq!(release(keys[0]), false);
        let until = Instant::now() + Duration::from_secs(25);
        let mut pids = HashSet::new();
        for (id, run) in editors.iter().zip(&runs) {
            let key = json!({"sessionId":catalog,"editorId":id});
            loop {
                let snapshot = invoke("editor_peek", key.clone()).unwrap();
                if snapshot["batch"]["active"] == false {
                    assert_eq!(snapshot["batch"]["statements"][0]["state"], "completed");
                    break;
                }
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(25));
            }
            let page = invoke(
                "editor_page",
                json!({"sessionId":catalog,"editorId":id,"runId":run,"statement":0,"index":0}),
            )
            .unwrap();
            pids.insert(
                page["page"]["rows"][0][0]["value"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
            invoke("editor_close", key).unwrap();
        }
        assert_eq!(pids.len(), 20);
        assert_eq!(open(keys[20]).unwrap_err()["kind"], "rejected");
        assert_eq!(open(keys[0]).unwrap_err()["kind"], "rejected");
        assert!(open(keys[21]).is_ok());
        assert_eq!(release(keys[21]), true);
        assert_eq!(open(keys[21]).unwrap_err()["kind"], "rejected");
        assert!(host.handles.0.lock().unwrap().is_empty());
    }
}
