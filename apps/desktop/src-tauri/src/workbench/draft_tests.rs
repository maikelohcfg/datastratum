use super::Workbench;
use crate::native_entry::EntryChoice;
use crate::profiles::{Profiles, id};
use crate::{draft_commands, editor_commands, profile_fixture};
use datastratum_core::ProfileStorage;
use datastratum_credentials::SecretValue;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};
use tauri::async_runtime::block_on;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::{App, Manager, WebviewWindow, WebviewWindowBuilder, webview::InvokeRequest};
use uuid::Uuid;

const DRAFT_FILE: &str = "private-drafts.sqlite";
const SOURCE: &str = "-- pedido 📦; conservar espacios  \r\nSELECT :customer::text, 'línea; dos' AS label;\r\nSELECT ";

fn app(profiles: Profiles, host: Workbench) -> App<MockRuntime> {
    mock_builder()
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            host,
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(profiles)
        .invoke_handler(tauri::generate_handler![
            crate::workbench_context,
            editor_commands::editor_draft_ticket,
            editor_commands::editor_open,
            editor_commands::editor_start,
            editor_commands::editor_peek,
            editor_commands::editor_page,
            draft_commands::private_draft_list,
            draft_commands::private_draft_prepare,
            draft_commands::private_draft_receipt,
            draft_commands::private_draft_create,
            draft_commands::private_draft_update,
            draft_commands::private_draft_read,
            draft_commands::private_draft_remove,
            draft_commands::private_draft_open,
            draft_commands::private_draft_adopt,
            draft_commands::private_draft_release
        ])
        .build(crate::desktop_context())
        .unwrap()
}

fn window(app: &App<MockRuntime>, name: &str) -> WebviewWindow<MockRuntime> {
    WebviewWindowBuilder::new(app, name, Default::default())
        .build()
        .unwrap()
}

fn invoke(window: &WebviewWindow<MockRuntime>, command: &str, args: Value) -> Result<Value, Value> {
    let url = if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    get_ipc_response(
        window,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: url.parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: crate::workspaces::test_headers(window),
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|response| response.deserialize().unwrap())
}

#[test]
fn only_the_main_connected_workbench_can_access_private_drafts() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(Profiles::new(dir.path().into()), Workbench::new(None));
    let main = window(&app, "main");
    let secondary = window(&app, "secondary");
    let args = json!({
        "sessionId":Uuid::new_v4(),"editorId":Uuid::new_v4(),"draftId":Uuid::new_v4(),
        "generation":Uuid::new_v4(),"requestId":Uuid::new_v4(),"revision":1,
        "expectedVersion":1,"earlier":false,"title":"query-1.sql","source":SOURCE,"kind":"private"
    });
    for command in [
        "editor_draft_ticket",
        "private_draft_list",
        "private_draft_prepare",
        "private_draft_receipt",
        "private_draft_create",
        "private_draft_update",
        "private_draft_read",
        "private_draft_remove",
        "private_draft_open",
        "private_draft_adopt",
    ] {
        assert!(
            invoke(&main, command, args.clone()).is_err(),
            "{command} accepted a disconnected handle"
        );
        assert!(
            invoke(&secondary, command, args.clone()).is_err(),
            "{command} accepted a secondary window"
        );
    }
    assert!(invoke(&secondary, "private_draft_release", args).is_err());
    assert!(!dir.path().join(DRAFT_FILE).exists());
}

#[cfg(feature = "fixtures")]
#[test]
#[ignore = "uses the restricted loopback development reader"]
fn a_launcher_editor_cannot_persist_or_recover_private_sql() {
    use datastratum_application::connection::ConnectionMode;
    let dir = tempfile::tempdir().unwrap();
    let host = Workbench::new(Some((ConnectionMode::LoopbackFixture, dir.path().into())));
    let app = app(Profiles::new(dir.path().into()), host);
    let main = window(&app, "main");
    let session =
        invoke(&main, "workbench_context", json!({})).unwrap()["target"]["sessionId"].clone();
    let editor = invoke(&main, "editor_open", json!({"sessionId":session})).unwrap();
    let source = json!({"sessionId":session,"editorId":editor["editorId"],"generation":Uuid::nil(),
        "requestId":Uuid::new_v4(),"title":"query-1.sql","source":SOURCE});
    assert!(
        invoke(
            &main,
            "editor_draft_ticket",
            json!({"sessionId":session,"kind":"private"})
        )
        .is_err()
    );
    assert!(invoke(&main, "private_draft_create", source.clone()).is_err());
    assert!(invoke(&main, "private_draft_prepare", source).is_err());
    for earlier in [false, true] {
        assert!(
            invoke(
                &main,
                "private_draft_list",
                json!({"sessionId":session,"earlier":earlier})
            )
            .is_err()
        );
    }
    assert!(!dir.path().join(DRAFT_FILE).exists());
    let _ = block_on(app.state::<crate::workspaces::Workspaces>().sole().close());
}

struct Session {
    app: App<MockRuntime>,
    main: WebviewWindow<MockRuntime>,
    catalog: String,
    owner: Uuid,
    revision: u32,
}

impl Session {
    /// Each instance gets fresh vault/session handles and only the temporary fixture CA.
    fn connect(directory: &Path, existing: Option<Uuid>) -> Self {
        let ca = std::fs::read(std::env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
        let profiles = Profiles::with_fixture_ca(directory.into(), ca);
        let app = app(profiles.clone(), Workbench::new(None));
        let host = app.state::<crate::workspaces::Workspaces>().sole();
        let (owner, revision) = block_on(async {
            let saved = profiles
                .run(move |registry| {
                    let opened = registry.open(existing)?;
                    assert!(
                        !opened.credential_attached,
                        "session-only password survived a restart"
                    );
                    let fields = if existing.is_some() {
                        opened.fields
                    } else {
                        let mut fields = profile_fixture::fields(false);
                        fields.name = format!("Draft test {}", Uuid::new_v4());
                        fields
                    };
                    let draft = id(&opened.draft_id)?;
                    let password = std::env::var("DS_PROFILE_READER_PASSWORD").unwrap();
                    let attached = registry.accept_entry(
                        draft,
                        fields.clone(),
                        Some(EntryChoice {
                            storage: ProfileStorage::Session,
                            secret: SecretValue::new(password.into_bytes()),
                        }),
                    )?;
                    if existing.is_some() {
                        Ok(attached)
                    } else {
                        registry.save(draft, fields)
                    }
                })
                .await
                .unwrap();
            let owner = id(saved.profile_id.as_deref().unwrap()).unwrap();
            let revision = saved.revision;
            let material = profiles
                .run(move |r| r.saved_material((owner, revision)))
                .await
                .unwrap();
            let live = material.connect(profiles.fixture_ca()).await.unwrap();
            host.connect_saved(live, (owner, revision), saved.fields, &profiles)
                .await
                .unwrap();
            (owner, revision)
        });
        let main = window(&app, "main");
        let target = &invoke(&main, "workbench_context", json!({})).unwrap()["target"];
        assert_eq!(target["connectionRevision"], revision);
        let catalog = target["sessionId"].as_str().unwrap().to_owned();
        Self {
            app,
            main,
            catalog,
            owner,
            revision,
        }
    }

    fn call(&self, command: &str, mut args: Value) -> Result<Value, Value> {
        args.as_object_mut()
            .unwrap()
            .entry("sessionId")
            .or_insert_with(|| json!(self.catalog));
        invoke(&self.main, command, args)
    }

    fn list(&self, earlier: bool) -> Value {
        self.call("private_draft_list", json!({"earlier":earlier}))
            .unwrap()
    }

    fn ticket(&self) -> Uuid {
        let value = self
            .call("editor_draft_ticket", json!({"kind":"private"}))
            .unwrap();
        Uuid::parse_str(value.as_str().unwrap()).unwrap()
    }

    fn close(self) {
        let _ = block_on(
            self.app
                .state::<crate::workspaces::Workspaces>()
                .sole()
                .close(),
        );
    }
}

fn audit_count(directory: &Path) -> u32 {
    Connection::open_with_flags(
        directory.join("activity.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .query_row(
        "SELECT count(*) FROM operation WHERE action='sql'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

fn start_prior_transaction(session: &Session, editor: &Value, secret: &str) {
    let run = Uuid::new_v4();
    session
        .call(
            "editor_start",
            json!({
                "editorId":editor,"requestId":run,"source":"BEGIN; SELECT upper(:memo::text);",
                "scope":"all","start":0,"end":0,"bindings":[{"key":":memo","value":secret}]
            }),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let observed = session
            .call("editor_peek", json!({"editorId":editor}))
            .unwrap();
        if observed["batch"]["active"] == false {
            assert_eq!(observed["transaction"], "active");
            assert_eq!(observed["batch"]["statements"][1]["state"], "completed");
            break;
        }
        assert!(Instant::now() < deadline, "fixture read did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    let page = session
        .call(
            "editor_page",
            json!({
                "editorId":editor,"runId":run,"statement":1,"index":0
            }),
        )
        .unwrap();
    assert_eq!(
        page["page"]["rows"][0][0]["value"],
        secret.to_ascii_uppercase()
    );
}

#[test]
#[ignore = "requires the local disposable TLS profile fixture"]
fn private_drafts_survive_restart_without_replaying_the_editor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let initial = Session::connect(path, None);
    let owner = initial.owner;
    let revision = initial.revision;
    let old_catalog = initial.catalog.clone();
    assert_eq!(initial.list(false), json!([]));
    let editor = initial.call("editor_open", json!({})).unwrap()["editorId"].clone();
    let bind = "runtime-only-memo-93d28";
    start_prior_transaction(&initial, &editor, bind);
    assert!(
        !path.join(DRAFT_FILE).exists(),
        "an ordinary run persisted a private draft"
    );
    assert_eq!(audit_count(path), 2);
    let generation = initial
        .call("private_draft_prepare", json!({"editorId":editor}))
        .unwrap();
    let create = json!({"editorId":editor,"generation":generation,"requestId":Uuid::new_v4(),
        "title":"query-1.sql","source":SOURCE});
    let first = initial
        .call("private_draft_create", create.clone())
        .unwrap();
    let receipt = json!({"editorId":editor, "requestId":create["requestId"]});
    assert_eq!(
        initial
            .call("private_draft_receipt", receipt.clone())
            .unwrap(),
        json!({"summary":first, "source":SOURCE})
    );
    assert!(
        initial
            .call(
                "private_draft_receipt",
                json!({"editorId":editor,"requestId":Uuid::new_v4()})
            )
            .unwrap()
            .is_null()
    );
    assert_eq!(initial.call("private_draft_create", create).unwrap(), first);
    assert_eq!(first["version"], 1);
    let draft = first["id"].as_str().unwrap();
    let second_source = format!("{SOURCE}* FROM public.desktop_tls_sample WHERE ");
    let update =
        json!({"editorId":editor,"draftId":draft,"expectedVersion":1,"source":second_source});
    let second = initial
        .call("private_draft_update", update.clone())
        .unwrap();
    assert_eq!(second["version"], 2);
    assert_eq!(
        initial.call("private_draft_update", update).unwrap(),
        second
    );
    assert!(
        initial
            .call(
                "private_draft_update",
                json!({
                    "editorId":editor,"draftId":draft,"expectedVersion":1,"source":"stale writer"
                })
            )
            .is_err()
    );
    assert!(
        initial
            .call(
                "private_draft_remove",
                json!({"revision":revision,"draftId":draft,"expectedVersion":1})
            )
            .is_err()
    );
    assert!(
        initial
            .call("private_draft_prepare", json!({"editorId":Uuid::new_v4()}))
            .is_err()
    );
    assert!(
        !path.join("query-history.sqlite").exists(),
        "saving a draft enabled query history"
    );
    initial.close();
    for name in [DRAFT_FILE, "activity.sqlite"] {
        let bytes = std::fs::read(path.join(name)).unwrap();
        for marker in [bind.to_owned(), bind.to_ascii_uppercase()] {
            assert!(
                !bytes
                    .windows(marker.len())
                    .any(|window| window == marker.as_bytes()),
                "{name} contained a runtime binding or result"
            );
        }
    }

    let restored = Session::connect(path, Some(owner));
    assert_eq!(restored.revision, revision);
    assert_ne!(restored.catalog, old_catalog);
    assert!(
        restored
            .call(
                "private_draft_list",
                json!({"sessionId":old_catalog,"earlier":false})
            )
            .is_err()
    );
    assert_eq!(restored.list(false), json!([second]));
    assert!(!restored.list(false).to_string().contains("pedido"));
    let read = json!({"draftId":draft,"revision":revision});
    let document = restored.call("private_draft_read", read.clone()).unwrap();
    assert_eq!(document, json!({"summary":second,"source":second_source}));
    let request = restored.ticket();
    let open = json!({"requestId":request,"draftId":draft,"expectedVersion":2});
    let opened = restored.call("private_draft_open", open.clone()).unwrap();
    assert_eq!(restored.call("private_draft_open", open).unwrap(), opened);
    assert_eq!(opened["sql"], second_source);
    let new_editor = &opened["editor"]["editorId"];
    assert_ne!(new_editor, &editor);
    assert!(
        restored
            .call("private_draft_prepare", json!({"editorId":new_editor}))
            .is_err(),
        "unadopted draft editor could capture text"
    );
    restored
        .call(
            "private_draft_adopt",
            json!({"editorId":new_editor,"requestId":request}),
        )
        .unwrap();
    let fresh = restored
        .call("editor_peek", json!({"editorId":new_editor}))
        .unwrap();
    assert_eq!(fresh["transaction"], "idle");
    assert!(fresh["batch"].is_null());
    assert_eq!(audit_count(path), 2, "a restored draft submitted SQL");

    // A renderer that receives a release acknowledgement discards the request.
    // Even after later handoffs, its delayed open must never allocate a tab.
    let abandoned_request = restored.ticket();
    restored
        .call(
            "private_draft_release",
            json!({"requestId":abandoned_request}),
        )
        .unwrap();
    for _ in 0..256 {
        let later = restored.ticket();
        restored
            .call("private_draft_release", json!({"requestId":later}))
            .unwrap();
    }
    assert!(
        restored
            .call(
                "private_draft_open",
                json!({
                    "requestId":abandoned_request,"draftId":draft,"expectedVersion":2
                })
            )
            .is_err(),
        "a released private draft request allocated an unowned editor"
    );

    // An edit via a separate registry must invalidate the already-open session.
    let profiles = Profiles::new(path.into());
    let revised = block_on(profiles.run(move |registry| {
        let saved = registry.open(Some(owner))?;
        let mut fields = saved.fields;
        fields.name = "Updated draft test profile".into();
        Ok(registry.save(id(&saved.draft_id)?, fields)?.revision)
    }))
    .unwrap();
    assert!(restored.call("private_draft_read", read.clone()).is_err());
    restored.close();
    let current = Session::connect(path, Some(owner));
    assert_eq!(current.revision, revised);
    assert!(revised > revision);
    assert_eq!(current.list(false), json!([]));
    assert_eq!(current.list(true), json!([second]));
    assert_eq!(
        current.call("private_draft_read", read.clone()).unwrap(),
        document
    );
    let current_editor = current.call("editor_open", json!({})).unwrap()["editorId"].clone();
    assert!(current.call("private_draft_update", json!({
        "editorId":current_editor,"draftId":draft,"expectedVersion":2,"source":"wrong revision"
    })).is_err());
    assert!(
        current
            .call(
                "private_draft_open",
                json!({
                    "requestId":current.ticket(),"draftId":draft,"expectedVersion":2
                })
            )
            .is_err()
    );
    let unrelated = Session::connect(path, None);
    assert_eq!(unrelated.list(false), json!([]));
    assert_eq!(unrelated.list(true), json!([]));
    assert!(unrelated.call("private_draft_read", read.clone()).is_err());
    let remove = json!({"revision":revision,"draftId":draft,"expectedVersion":2});
    // Removing an absent ID is idempotent and reveals no foreign record.
    unrelated
        .call("private_draft_remove", remove.clone())
        .unwrap();
    unrelated.close();
    assert_eq!(
        current.call("private_draft_read", read.clone()).unwrap(),
        document
    );
    current.call("private_draft_remove", remove).unwrap();
    assert_eq!(current.list(true), json!([]));
    assert!(current.call("private_draft_read", read).is_err());
    current.close();
    assert_eq!(audit_count(path), 2);
}
