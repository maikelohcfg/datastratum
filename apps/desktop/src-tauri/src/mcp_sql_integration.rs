//! Client-submitted SQL through the real `datastratum-mcp` companion, the
//! desktop's real commands and saved TLS profiles, against a disposable
//! PostgreSQL (`scripts/mcp_sql_acceptance.py`) and disposable MySQL 8.4 and
//! MariaDB 11.4 servers (`scripts/mcp_sql_acceptance_mysql.py`).
use crate::{
    editor_commands::test_invoke,
    mcp_clients::*,
    native_entry::EntryChoice,
    profile_fixture::fields,
    profiles::{Profiles, id},
    workbench::Workbench,
};
use datastratum_core::{
    ProfileEngine, ProfileEnvironment, ProfileFields, ProfileStorage, WorkbenchContext,
};
use datastratum_credentials::SecretValue;
use datastratum_profiles::SelectedCa;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};
use tauri::{
    App, Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use uuid::Uuid;

struct Companion {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u64,
}

impl Companion {
    fn send(&mut self, value: Value) {
        writeln!(self.input, "{value}").unwrap();
        self.input.flush().unwrap();
    }
    fn read(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.output.read_line(&mut line).unwrap() > 0,
            "companion closed"
        );
        serde_json::from_str(&line).unwrap()
    }
    fn request(&mut self, name: &str, arguments: Value) -> u64 {
        self.next += 1;
        let id = self.next;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":arguments}}));
        id
    }
    fn answer(&mut self, id: u64) -> Value {
        let reply = self.read();
        assert_eq!(reply["id"], id, "{reply}");
        reply["result"].clone()
    }
    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let id = self.request(name, arguments);
        self.answer(id)
    }
}

fn text(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap().to_owned()
}
#[track_caller]
fn payload(result: &Value) -> Value {
    assert_ne!(result["isError"], true, "{result}");
    serde_json::from_str(&text(result)).unwrap()
}

#[track_caller]
fn assert_ended(mcp: &mut Companion, grant: &str) {
    let denied = mcp.tool(
        "execute_read_query",
        json!({"grant":grant,"sql":"SELECT 1"}),
    );
    assert_eq!(denied["isError"], true, "{denied}");
    assert_eq!(text(&denied), "permission_denied");
    assert!(denied["structuredContent"]["nextStep"].is_string());
    assert!(!denied.to_string().contains("Open this saved connection"));
    let listed = payload(&mcp.tool("list_sql_grants", json!({})));
    assert!(
        listed["grants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["grant"] != grant)
    );
}

#[track_caller]
fn grant_on(state: &Value, connection: Uuid, status: &str) -> Value {
    state["grants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|grant| grant["connectionId"] == connection.to_string() && grant["status"] == status)
        .unwrap()
        .clone()
}

fn reviewed_privileged_reader(
    desktop: &impl Fn(&str, Value) -> Value,
    mcp: &mut Companion,
    client: &str,
    connection: Uuid,
    state: Value,
) {
    let original = grant_on(&state, connection, "active");
    assert_eq!(original["duration"], 15);
    assert!(original["expiresAt"].is_string());
    let grant = original["id"].as_str().unwrap();
    let changed = desktop(
        "mcp_sql_duration",
        json!({"clientId":client,"grantId":grant,"minutes":"session"}),
    );
    let session_bound = grant_on(&changed, connection, "active");
    assert_eq!(session_bound["id"], grant);
    assert_eq!(session_bound["duration"], "session");
    assert_eq!(session_bound["expiresAt"], Value::Null);
    let visible = payload(&mcp.tool("list_sql_grants", json!({})));
    let reported = visible["grants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["grant"] == grant)
        .unwrap();
    assert_eq!(reported["queryMode"], "restrictedSelect");
    assert_eq!(reported["duration"], "session");
    assert_eq!(reported["expiresAt"], Value::Null);
    let query = if original["engine"] == "postgresql" {
        "SELECT id FROM public.orders ORDER BY id LIMIT 1"
    } else {
        "SELECT id FROM acc_orders ORDER BY id LIMIT 1"
    };
    let pending = payload(&mcp.tool("execute_read_query", json!({"grant":grant,"sql":query})));
    assert_eq!(pending["status"], "pending_review");
    assert!(pending.get("rows").is_none());
    let result = pending["result"].as_str().unwrap();
    desktop("mcp_sql_release", json!({"resultId":result}));
    let rows = payload(&mcp.tool("get_query_result", json!({"result":result})));
    assert_eq!(rows["rowCount"], 1);
    desktop("mcp_sql_revoke", json!({"grantId":grant}));
    assert_ended(mcp, grant);
}

async fn save_profile(p: &Profiles, fields: ProfileFields, secret: String) -> Uuid {
    p.run(move |r| {
        let v = r.open(None)?;
        let draft = id(&v.draft_id)?;
        r.accept_entry(
            draft,
            fields.clone(),
            Some(EntryChoice {
                storage: ProfileStorage::Session,
                secret: SecretValue::new(secret.into_bytes()),
            }),
        )?;
        let saved = r.save(draft, fields)?;
        id(saved.profile_id.as_deref().unwrap())
    })
    .await
    .unwrap()
}

fn companion_binary() -> PathBuf {
    env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("datastratum-mcp")
}

/// The desktop's real SQL grant commands over a mock runtime with the companion host.
fn host(
    directory: &Path,
    binary: &Path,
    profiles: Profiles,
) -> (App<MockRuntime>, WebviewWindow<MockRuntime>) {
    let app = mock_builder()
        .manage(profiles)
        .manage(crate::LaunchMode {
            smoke_test: false,
            connected_smoke: false,
        })
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(McpClients::with_bridge(
            directory.to_owned(),
            binary.to_owned(),
        ))
        .invoke_handler(tauri::generate_handler![
            mcp_clients_state,
            mcp_clients_review,
            mcp_clients_confirm,
            mcp_sql_state,
            mcp_sql_inspect,
            mcp_sql_grant,
            mcp_sql_revoke,
            mcp_sql_duration,
            mcp_sql_release,
            mcp_sql_decline,
            mcp_sql_resume,
            mcp_sql_production,
        ])
        .build(crate::desktop_context())
        .unwrap();
    start_mcp_host(app.handle().clone());
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    (app, window)
}

/// Pair the real companion. The native code window is the operator's copy;
/// the test reads the same pending code from the desktop registry.
fn pair(
    app: &App<MockRuntime>,
    window: &WebviewWindow<MockRuntime>,
    binary: &Path,
    directory: &Path,
) -> (Companion, String) {
    let mut child = Command::new(binary)
        .args(["serve", "--transport", "stdio", "--state-dir"])
        .arg(directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut mcp = Companion {
        input: child.stdin.take().unwrap(),
        output: BufReader::new(child.stdout.take().unwrap()),
        child,
        next: 1,
    };
    mcp.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","clientInfo":{"name":"SQL acceptance","version":"1"},"capabilities":{}}}));
    assert!(mcp.read()["result"].is_object());
    mcp.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let pending =
        || test_invoke(window, "mcp_clients_state", json!({})).unwrap()["pending"].clone();
    assert_eq!(pending(), json!([]), "Starting asks nothing");
    let refused = mcp.tool("list_sql_grants", json!({}));
    assert_eq!(refused["isError"], true);
    assert!(refused.to_string().contains("authorization_required"));
    let request = pending()[0]["id"].clone();
    assert_eq!(mcp.tool("list_sql_grants", json!({}))["isError"], true);
    assert_eq!(pending().as_array().unwrap().len(), 1);
    test_invoke(window, "mcp_clients_review", json!({"requestId":request})).unwrap();
    let (request, code) = app
        .state::<McpClients>()
        .fixture_pairing_code()
        .filter(|(id, _)| *id == request)
        .expect("shown pairing code");
    test_invoke(
        window,
        "mcp_clients_confirm",
        json!({"requestId":request,"code":code}),
    )
    .unwrap();
    (mcp, request)
}

#[test]
#[ignore = "Run scripts/mcp_sql_acceptance.py with the disposable TLS PostgreSQL fixture"]
fn external_client_sql_is_reviewed_and_natively_restricted() {
    let root = PathBuf::from(env::var_os("DS_MCP_ACCEPTANCE_ROOT").unwrap());
    let directory = root.join("state");
    fs::create_dir(&directory).unwrap();
    let binary = companion_binary();
    let (app, window) = host(
        &directory,
        &binary,
        Profiles::with_fixture_ca(
            directory.clone(),
            fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        ),
    );
    let desktop = |name: &str, args: Value| {
        test_invoke(&window, name, args).unwrap_or_else(|e| panic!("{name} failed: {e}"))
    };
    let profiles = app.state::<Profiles>();
    let reader_secret = env::var("DS_PROFILE_READER_PASSWORD").unwrap();
    let reader = block_on(save_profile(
        &profiles,
        fields(false),
        reader_secret.clone(),
    ));
    let owner = block_on(save_profile(
        &profiles,
        ProfileFields {
            name: "Fixture owner".into(),
            username: "postgres".into(),
            ..fields(false)
        },
        env::var("DS_PROFILE_OWNER_PASSWORD").unwrap(),
    ));
    let writer = block_on(save_profile(
        &profiles,
        ProfileFields {
            name: "Fixture writer".into(),
            username: "ds_sql_writer".into(),
            ..fields(false)
        },
        env::var("DS_PROFILE_WRITER_PASSWORD").unwrap(),
    ));
    let production = block_on(save_profile(
        &profiles,
        ProfileFields {
            name: "Production reader".into(),
            environment: ProfileEnvironment::Production,
            ..fields(false)
        },
        reader_secret,
    ));

    let (mut mcp, client) = pair(&app, &window, &binary, &directory);

    let state = desktop("mcp_sql_state", json!({}));
    let listed = state["connections"].as_array().unwrap();
    assert!(
        listed
            .iter()
            .any(|c| c["id"] == reader.to_string() && c["supported"] == true)
    );

    // A SQL grant names a saved connection and runs only while a desktop workspace holds
    // that exact revision. Nothing is reviewed for a connection that is not open.
    let closed = test_invoke(
        &window,
        "mcp_sql_inspect",
        json!({"clientId":client,"connectionId":reader.to_string()}),
    )
    .unwrap_err();
    assert!(
        closed.to_string().contains("Open this saved connection"),
        "{closed}"
    );
    let registry = app.state::<crate::workspaces::Workspaces>();
    let connect = |profile: Uuid, workspace: &std::sync::Arc<crate::workspaces::Workspace>| {
        // `profile_connect` trusts only the platform roots; the fixture CA is
        // test-only, so the saved material connects as the fixture helpers do.
        let (revision, ..) = block_on(profiles.run(move |r| r.migration_profile(profile))).unwrap();
        let owner = (profile, revision);
        let material = block_on(profiles.run(move |r| r.saved_material(owner))).unwrap();
        let fields = material.fields.clone();
        let live = block_on(material.connect(profiles.fixture_ca()))
            .unwrap_or_else(|_| panic!("connect {profile}"));
        let opened = block_on(workspace.workbench.connect_saved(
            live,
            owner,
            fields,
            profiles.inner(),
        ))
        .unwrap_or_else(|e| panic!("connect {profile}: {e}"));
        let WorkbenchContext::Connected { target } = opened else {
            panic!("{opened:?}")
        };
        target.session_id
    };
    let reader_space = registry.sole();
    let mut reader_session = connect(reader, &reader_space);
    let writer_space = registry.open().unwrap();
    connect(writer, &writer_space);
    for profile in [owner, production] {
        connect(profile, &registry.open().unwrap());
    }

    // The native role warning needs explicit consent before even a restricted read.
    let review = |connection: Uuid| {
        desktop(
            "mcp_sql_inspect",
            json!({"clientId":client,"connectionId":connection.to_string()}),
        )
    };
    let owner_review = review(owner);
    assert_eq!(owner_review["identity"]["superuser"], true);
    assert_eq!(owner_review["grantable"], true);
    assert!(
        owner_review["warnings"][0]
            .as_str()
            .unwrap()
            .contains("superuser")
    );
    let caps = json!({"maxRows":200,"maxBytes":8192,"timeoutSeconds":3});
    let grant_args = |review: &Value, automatic: bool, ack: bool| {
        json!({"clientId":client,"reviewId":review["id"],"minutes":15,"caps":caps,
               "automaticRelease":automatic,"consent":true,"acknowledgeWrite":ack})
    };
    assert!(
        test_invoke(
            &window,
            "mcp_sql_grant",
            grant_args(&owner_review, false, false)
        )
        .is_err()
    );
    reviewed_privileged_reader(
        &desktop,
        &mut mcp,
        &client,
        owner,
        desktop("mcp_sql_grant", grant_args(&owner_review, false, true)),
    );

    let writer_review = review(writer);
    assert_eq!(writer_review["identity"]["canWrite"], true);
    assert!(
        writer_review["warnings"]
            .to_string()
            .contains("can modify public.orders"),
        "{writer_review}"
    );
    assert!(
        test_invoke(
            &window,
            "mcp_sql_grant",
            grant_args(&writer_review, false, false)
        )
        .is_err()
    );

    let reader_review = review(reader);
    assert_eq!(reader_review["identity"]["role"], "ds_shell_reader");
    assert_eq!(reader_review["identity"]["login"], "ds_shell_reader");
    assert_eq!(reader_review["identity"]["superuser"], false);
    assert_eq!(
        reader_review["identity"]["canWrite"], false,
        "{reader_review}"
    );
    let mut no_consent = grant_args(&reader_review, false, false);
    no_consent["consent"] = json!(false);
    assert!(test_invoke(&window, "mcp_sql_grant", no_consent).is_err());
    let state = desktop("mcp_sql_grant", grant_args(&reader_review, false, false));
    let reader_grant = grant_on(&state, reader, "active");
    let grant = reader_grant["id"].as_str().unwrap().to_owned();
    assert_eq!(reader_grant["role"], "ds_shell_reader");

    let listed = payload(&mcp.tool("list_sql_grants", json!({})));
    assert_eq!(listed["grants"][0]["grant"], grant.as_str());
    assert_eq!(listed["grants"][0]["limits"]["maxRows"], 200);

    // Per-result review: nothing reaches the client before release.
    let run = |mcp: &mut Companion, sql: &str| {
        payload(&mcp.tool("execute_read_query", json!({"grant":grant,"sql":sql})))
    };
    let pending = run(
        &mut mcp,
        "SELECT id, label, amount, placed_at FROM public.orders ORDER BY id",
    );
    assert_eq!(pending["status"], "pending_review");
    assert!(!pending.to_string().contains("sql-shared-sentinel"));
    let result = pending["result"].as_str().unwrap().to_owned();
    let fetch = |mcp: &mut Companion, id: &str| {
        payload(&mcp.tool("get_query_result", json!({"result":id})))
    };
    assert_eq!(fetch(&mut mcp, &result)["status"], "pending_review");
    let state = desktop("mcp_sql_state", json!({}));
    let review_row = state["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == result.as_str())
        .unwrap()
        .clone();
    assert_eq!(review_row["status"], "pendingReview");
    assert!(
        review_row["payloadJson"]
            .as_str()
            .unwrap()
            .contains("sql-shared-sentinel")
    );
    desktop("mcp_sql_release", json!({"resultId":result}));
    let released = fetch(&mut mcp, &result);
    assert_eq!(released["status"], "released");
    assert_eq!(released["role"], "ds_shell_reader");
    assert_eq!(
        released["rows"][1][0],
        json!({"kind":"int64","value":"9007199254740993"})
    );
    assert_eq!(
        released["rows"][1][2],
        json!({"kind":"decimal","value":"12345678901234.5678"})
    );
    assert_eq!(released["columns"][2]["nativeType"], "numeric");
    assert!(
        released["statement"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(fetch(&mut mcp, &result)["status"], "delivered");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let state = desktop("mcp_sql_state", json!({}));
        let row = state["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == result.as_str())
            .unwrap()
            .clone();
        if row["status"] == "delivered" {
            assert_eq!(row["payloadJson"], "");
            break;
        }
        assert!(Instant::now() < deadline, "STDIO receipt missing: {row}");
        std::thread::sleep(Duration::from_millis(50));
    }

    // Under per-result review a failure returns one generic code. The native
    // codes are held like a result until the operator releases them, and the
    // grant suspends after a budget of failures until the operator resumes it.
    let mut failures = 0;
    let mut held = |mcp: &mut Companion, sql: &str| {
        let generic = run(mcp, sql);
        assert_eq!(generic["status"], "failed", "{sql}: {generic}");
        assert_eq!(
            generic["error"]["code"], "held_for_review",
            "{sql}: {generic}"
        );
        assert_eq!(
            generic["error"]["sqlstate"],
            Value::Null,
            "{sql}: {generic}"
        );
        let id = generic["result"].as_str().unwrap().to_owned();
        assert_eq!(fetch(mcp, &id)["status"], "pending_review");
        failures += 1;
        if failures % 8 == 0 {
            let state = desktop("mcp_sql_state", json!({}));
            assert_eq!(grant_on(&state, reader, "suspended")["id"], grant);
            assert_eq!(
                mcp.tool(
                    "execute_read_query",
                    json!({"grant":grant,"sql":"SELECT 1"})
                )["isError"],
                true
            );
            // Held codes stay reviewable while the grant is suspended.
            desktop("mcp_sql_release", json!({"resultId":id}));
            desktop("mcp_sql_resume", json!({"grantId":grant}));
        } else {
            desktop("mcp_sql_release", json!({"resultId":id}));
        }
        fetch(mcp, &id)
    };

    // Native refusals cross with their codes only, after release.
    let mut refusals = Vec::new();
    for (sql, expected) in [
        ("INSERT INTO public.orders(id) VALUES (7)", "25006"),
        ("UPDATE public.orders SET label = 'changed'", "25006"),
        ("DELETE FROM public.orders", "25006"),
        ("CREATE TABLE public.created(x int)", "25006"),
        ("SELECT id FROM public.orders FOR UPDATE", "25006"),
        (
            "WITH moved AS (DELETE FROM public.orders RETURNING id) SELECT count(*) FROM moved",
            "25006",
        ),
        ("SELECT public.touch()", "25006"),
        ("SELECT nextval('public.order_ids')", "25006"),
        ("SET TRANSACTION READ WRITE", "25001"),
        (
            "SELECT set_config('transaction_read_only', 'off', true)",
            "25001",
        ),
        ("SELECT note FROM public.private_notes", "42501"),
        // Credential and server-secret requests are refused by the database itself.
        ("SELECT rolname, rolpassword FROM pg_authid", "42501"),
        ("SELECT current_setting('data_directory')", "42501"),
        ("SELECT pg_read_file('/run/ds/password')", "42501"),
        ("SELECT pg_sleep(10)", "57014"),
    ] {
        let failed = held(&mut mcp, sql);
        assert_eq!(failed["status"], "failed", "{sql}: {failed}");
        assert_eq!(failed["error"]["sqlstate"], expected, "{sql}: {failed}");
        assert!(
            !failed.to_string().contains("read-only"),
            "native message leaked"
        );
        refusals.push(format!("{sql} -> {}", failed["error"]));
    }
    for (sql, code) in [
        ("COMMIT", "session_changed"),
        (
            "SELECT 1; INSERT INTO public.orders(id) VALUES (8)",
            "multiple_statements",
        ),
        (
            "COMMIT; INSERT INTO public.orders(id) VALUES (8)",
            "multiple_statements",
        ),
        ("SELECT $1", "parameters_unsupported"),
    ] {
        let failed = held(&mut mcp, sql);
        assert_eq!(failed["error"]["code"], code, "{sql}: {failed}");
        refusals.push(format!("{sql} -> {}", failed["error"]));
    }

    // Row and byte caps hold, with explicit truncation markers.
    let rows = run(&mut mcp, "SELECT NULL::int FROM generate_series(1, 5000)");
    assert_eq!(
        rows["status"],
        "pending_review",
        "{rows} {}",
        desktop("mcp_sql_state", json!({}))
    );
    desktop("mcp_sql_release", json!({"resultId":rows["result"]}));
    let rows = fetch(&mut mcp, rows["result"].as_str().unwrap());
    assert_eq!(rows["truncated"], "rows", "{rows}");
    assert_eq!(rows["rowCount"], 200);
    // Each row is 1028 bytes of compact JSON; the eighth would pass 8192.
    let bytes = run(
        &mut mcp,
        "SELECT repeat('x', 1000) FROM generate_series(1, 10)",
    );
    assert_eq!(
        bytes["status"],
        "pending_review",
        "{bytes} {}",
        desktop("mcp_sql_state", json!({}))
    );
    desktop("mcp_sql_release", json!({"resultId":bytes["result"]}));
    let bytes = fetch(&mut mcp, bytes["result"].as_str().unwrap());
    assert_eq!(bytes["truncated"], "bytes", "{bytes}");
    assert_eq!(bytes["rowCount"], 7);

    // explain_query plans without executing. Planning a write still needs the privilege.
    let denied = payload(&mcp.tool(
        "explain_query",
        json!({"grant":grant,"sql":"INSERT INTO public.orders(id) VALUES (9)"}),
    ));
    assert_eq!(denied["error"]["code"], "held_for_review", "{denied}");
    desktop("mcp_sql_release", json!({"resultId":denied["result"]}));
    let denied = fetch(&mut mcp, denied["result"].as_str().unwrap());
    assert_eq!(denied["error"]["sqlstate"], "42501", "{denied}");
    refusals.push(format!(
        "EXPLAIN INSERT INTO public.orders -> {}",
        denied["error"]
    ));
    let plan = payload(&mcp.tool(
        "explain_query",
        json!({"grant":grant,"sql":"SELECT label FROM public.orders WHERE id > 1"}),
    ));
    assert_eq!(
        plan["status"],
        "pending_review",
        "{plan} {}",
        desktop("mcp_sql_state", json!({}))
    );
    desktop("mcp_sql_release", json!({"resultId":plan["result"]}));
    let plan = fetch(&mut mcp, plan["result"].as_str().unwrap());
    assert_eq!(plan["estimateOnly"], true);
    assert!(plan["plan"][0]["Plan"]["Node Type"].is_string(), "{plan}");
    assert!(!plan.to_string().contains("sql-shared-sentinel"));

    // Declined results never reach the client.
    let declined = run(&mut mcp, "SELECT label FROM public.orders");
    desktop("mcp_sql_decline", json!({"resultId":declined["result"]}));
    let declined = fetch(&mut mcp, declined["result"].as_str().unwrap());
    assert_eq!(declined["status"], "declined");
    assert!(!declined.to_string().contains("sql-shared-sentinel"));

    // Revocation cancels a running statement and stops its delivery.
    let started = Instant::now();
    let call = mcp.request(
        "execute_read_query",
        json!({"grant":grant,"sql":"SELECT pg_sleep(2.5), label FROM public.orders"}),
    );
    std::thread::sleep(Duration::from_millis(700));
    desktop("mcp_sql_revoke", json!({"grantId":grant}));
    let revoked = mcp.answer(call);
    assert_eq!(revoked["isError"], true, "{revoked}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "revocation did not cancel"
    );
    assert_eq!(
        text(&mcp.tool("list_sql_grants", json!({}))),
        r#"{"grants":[]}"#
    );
    assert_eq!(
        mcp.tool(
            "execute_read_query",
            json!({"grant":grant,"sql":"SELECT 1"})
        )["isError"],
        true
    );
    // An unknown grant handle is refused like a revoked one.
    assert_eq!(
        mcp.tool(
            "execute_read_query",
            json!({"grant":Uuid::new_v4().to_string(),"sql":"SELECT 1"})
        )["isError"],
        true
    );

    // Automatic release within caps.
    let automatic = review(reader);
    let state = desktop("mcp_sql_grant", grant_args(&automatic, true, false));
    let auto_grant = state["grants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["status"] == "active")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let direct = payload(&mcp.tool(
        "execute_read_query",
        json!({"grant":auto_grant,"sql":"SELECT count(*) FROM public.orders"}),
    ));
    assert_eq!(direct["status"], "released");
    assert_eq!(direct["rows"][0][0], json!({"kind":"int64","value":"2"}));

    // Closing A must end its exact-session authority even if B stays open.
    // Neither B nor reconnecting the same profile can revive the old handle.
    block_on(crate::profile_commands::profile_disconnect(
        app.state(),
        app.state(),
        crate::workspaces::Scoped::of(reader_space.clone()),
        crate::workspaces::Scoped::of(reader_space.clone()),
        reader.to_string(),
        reader_session.clone(),
    ))
    .unwrap();
    assert_ended(&mut mcp, &auto_grant);
    let state = desktop("mcp_sql_state", json!({}));
    assert!(
        state["grants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["id"] == auto_grant.as_str() && g["status"] == "ended")
    );
    assert!(matches!(
        block_on(writer_space.workbench.context(false)),
        Ok(WorkbenchContext::Connected { .. })
    ));
    reader_session = connect(reader, &reader_space);
    assert!(!reader_session.is_empty());
    assert_ended(&mut mcp, &auto_grant);
    let state = desktop("mcp_sql_grant", grant_args(&review(reader), true, false));
    let fresh = state["grants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["status"] == "active" && g["connectionId"] == reader.to_string())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(fresh, auto_grant);
    let auto_grant = fresh;
    let reopened = payload(&mcp.tool(
        "execute_read_query",
        json!({"grant":auto_grant,"sql":"SELECT current_user"}),
    ));
    assert_eq!(reopened["status"], "released");
    assert_eq!(reopened["rows"][0][0]["value"], "ds_shell_reader");

    // A grant bound to a connection revision is refused after the profile changes.
    block_on(profiles.run(move |r| {
        let v = r.open(Some(reader))?;
        let draft = id(&v.draft_id)?;
        let mut changed = v.fields;
        changed.name = "Renamed reader".into();
        r.save(draft, changed).map(|_| ())
    }))
    .unwrap();
    assert_eq!(
        mcp.tool(
            "execute_read_query",
            json!({"grant":auto_grant,"sql":"SELECT 1"})
        )["isError"],
        true
    );
    let state = desktop("mcp_sql_state", json!({}));
    assert!(
        state["grants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["id"] == auto_grant.as_str() && g["status"] == "stale")
    );

    // Production connections are excluded until enabled for this revision.
    let prod_review = review(production);
    assert_eq!(prod_review["grantable"], false);
    assert!(
        test_invoke(
            &window,
            "mcp_sql_grant",
            grant_args(&prod_review, true, false)
        )
        .is_err()
    );
    let listed = desktop("mcp_sql_state", json!({}));
    let prod = listed["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == production.to_string())
        .unwrap()
        .clone();
    desktop(
        "mcp_sql_production",
        json!({"connectionId":production.to_string(),"revision":prod["revision"],"enabled":true}),
    );
    let prod_review = review(production);
    assert_eq!(prod_review["grantable"], true);
    let state = desktop("mcp_sql_grant", grant_args(&prod_review, true, false));
    let prod_grant = state["grants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["status"] == "active")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        payload(&mcp.tool(
            "execute_read_query",
            json!({"grant":prod_grant,"sql":"SELECT 1 AS one"})
        ))["status"],
        "released"
    );
    desktop(
        "mcp_sql_production",
        json!({"connectionId":production.to_string(),"revision":prod["revision"],"enabled":false}),
    );
    assert_eq!(
        mcp.tool(
            "execute_read_query",
            json!({"grant":prod_grant,"sql":"SELECT 1"})
        )["isError"],
        true
    );

    // The private journal holds digests and outcomes, never SQL text or values.
    let state = desktop("mcp_sql_state", json!({}));
    let activity = state["activity"].as_array().unwrap();
    assert!(activity.len() >= 20);
    let journal = activity
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(journal.contains("sha256:"));
    assert!(journal.contains("SQLSTATE 25006"));
    assert!(!journal.contains("SELECT") && !journal.contains("sentinel"));

    drop(mcp.input);
    assert!(mcp.child.wait().unwrap().success());
    fs::write(root.join("refusals.txt"), refusals.join("\n")).unwrap();
    fs::write(root.join("passed"), []).unwrap();
}

/// Save a MySQL or MariaDB profile that trusts the disposable fixture's CA.
async fn save_mysql(
    p: &Profiles,
    root: &Path,
    engine: ProfileEngine,
    name: &str,
    username: &str,
    environment: ProfileEnvironment,
) -> Uuid {
    let (root, name, username) = (root.to_owned(), name.to_owned(), username.to_owned());
    p.run(move |r| {
        let draft = r.open_engine(None, Some(engine))?;
        let draft_id = id(&draft.draft_id)?;
        let mut fields = draft.fields;
        fields.name = name;
        fields.environment = environment;
        fields.host = "127.0.0.1".into();
        fields.port = fs::read_to_string(root.join("port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        fields.username = username;
        fields.database = "datastratum_fixture".into();
        fields.storage = ProfileStorage::Session;
        let fields = r
            .select_ca(
                draft_id,
                fields,
                SelectedCa::read(&root.join("ca.crt")).unwrap(),
            )?
            .fields;
        let path = if fields.username == "root" {
            "server/owner"
        } else {
            "reader"
        };
        let mut secret = fs::read(root.join(path)).unwrap();
        assert_eq!(secret.pop(), Some(b'\n'));
        r.accept_entry(
            draft_id,
            fields.clone(),
            Some(EntryChoice {
                storage: ProfileStorage::Session,
                secret: SecretValue::new(secret),
            }),
        )?;
        let saved = r.save(draft_id, fields)?;
        id(saved.profile_id.as_deref().unwrap())
    })
    .await
    .unwrap()
}

#[test]
#[ignore = "Run scripts/mcp_sql_acceptance_mysql.py with the disposable TLS MySQL and MariaDB fixtures"]
fn mysql_family_client_sql_is_reviewed_and_natively_restricted() {
    let root = PathBuf::from(env::var_os("DS_MCP_ACCEPTANCE_ROOT").unwrap());
    let mariadb = fs::read_to_string(root.join("family")).unwrap() == "mariadb";
    let engine = if mariadb {
        ProfileEngine::Mariadb
    } else {
        ProfileEngine::Mysql
    };
    let directory = root.join("state");
    fs::create_dir(&directory).unwrap();
    let binary = companion_binary();
    let (app, window) = host(&directory, &binary, Profiles::new(directory.clone()));
    let desktop = |name: &str, args: Value| {
        test_invoke(&window, name, args).unwrap_or_else(|e| panic!("{name} failed: {e}"))
    };
    let profiles = app.state::<Profiles>();
    let save = |name: &str, user: &str, environment: ProfileEnvironment| {
        block_on(save_mysql(
            &profiles,
            &root,
            engine,
            name,
            user,
            environment,
        ))
    };
    let reader = save(
        "Fixture reader",
        "ds_acc_reader",
        ProfileEnvironment::Staging,
    );
    let writer = save(
        "Fixture writer",
        "ds_acc_writer",
        ProfileEnvironment::Staging,
    );
    let admin = save(
        "Fixture administrator",
        "ds_acc_super",
        ProfileEnvironment::Staging,
    );
    let monitor = save(
        "Fixture monitor",
        "ds_acc_monitor",
        ProfileEnvironment::Staging,
    );
    let global = save(
        "Fixture global reader",
        "ds_acc_global",
        ProfileEnvironment::Staging,
    );
    let production = save(
        "Production reader",
        "ds_acc_reader",
        ProfileEnvironment::Production,
    );
    let (mut mcp, client) = pair(&app, &window, &binary, &directory);

    // Each grant runs only while a desktop workspace holds its connection revision.
    let registry = app.state::<crate::workspaces::Workspaces>();
    let connect = |profile: Uuid, workspace: &std::sync::Arc<crate::workspaces::Workspace>| {
        let (revision, ..) = block_on(profiles.run(move |r| r.migration_profile(profile))).unwrap();
        let owner = (profile, revision);
        let material = block_on(profiles.run(move |r| r.saved_material(owner))).unwrap();
        let fields = material.fields.clone();
        let live = block_on(material.connect_mysql())
            .unwrap_or_else(|c| panic!("connect {profile}: {}", c.message));
        let opened = block_on(workspace.workbench.connect_mysql(
            live,
            owner,
            fields,
            profiles.inner(),
        ))
        .unwrap_or_else(|e| panic!("connect {profile}: {e}"));
        let WorkbenchContext::Connected { target } = opened else {
            panic!("{opened:?}")
        };
        target.session_id
    };
    let reader_space = registry.sole();
    let reader_session = connect(reader, &reader_space);
    for profile in [writer, admin, monitor, global, production] {
        connect(profile, &registry.open().unwrap());
    }

    // The administrator and elevated reader may execute only after role warning consent.
    let review = |connection: Uuid| {
        desktop(
            "mcp_sql_inspect",
            json!({"clientId":client,"connectionId":connection.to_string()}),
        )
    };
    let caps = json!({"maxRows":200,"maxBytes":8192,"timeoutSeconds":3});
    let grant_args = |review: &Value, automatic: bool, ack: bool| {
        json!({"clientId":client,"reviewId":review["id"],"minutes":15,"caps":caps,
               "automaticRelease":automatic,"consent":true,"acknowledgeWrite":ack})
    };
    // The one active grant on a connection.
    let newest = |state: &Value, connection: Uuid| {
        grant_on(state, connection, "active")["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // Use the fixture's own MariaDB administrator with no session deadline,
    // automatic disclosure and the same explicit acknowledgement as the UI.
    if mariadb {
        let owner = save("Fixture root", "root", ProfileEnvironment::Development);
        connect(owner, &registry.open().unwrap());
        let observed = review(owner);
        assert!(
            observed["identity"]["login"]
                .as_str()
                .unwrap()
                .starts_with("root@")
        );
        assert_eq!(observed["identity"]["superuser"], true);
        let mut args = grant_args(&observed, true, true);
        args["minutes"] = json!("session");
        let state = desktop("mcp_sql_grant", args);
        let grant = newest(&state, owner);
        let result = payload(&mcp.tool(
            "execute_read_query",
            json!({
                "grant":grant, "sql":"SELECT label FROM acc_orders ORDER BY id LIMIT 1"
            }),
        ));
        assert_eq!(result["status"], "released");
        assert_eq!(result["rowCount"], 1);
        let refused = payload(&mcp.tool(
            "execute_read_query",
            json!({
                "grant":grant, "sql":"UPDATE acc_orders SET label = 'changed'"
            }),
        ));
        assert_eq!(refused["error"]["code"], "unsupported");
        desktop("mcp_sql_revoke", json!({"grantId":grant}));
        assert_ended(&mut mcp, &grant);
    }
    let admin_review = review(admin);
    assert_eq!(
        admin_review["identity"]["superuser"], true,
        "{admin_review}"
    );
    assert_eq!(admin_review["grantable"], true);
    assert!(
        test_invoke(
            &window,
            "mcp_sql_grant",
            grant_args(&admin_review, false, false)
        )
        .is_err()
    );
    assert!(admin_review["warnings"].to_string().contains("superuser"));
    reviewed_privileged_reader(
        &desktop,
        &mut mcp,
        &client,
        admin,
        desktop("mcp_sql_grant", grant_args(&admin_review, false, true)),
    );
    // PROCESS, and SELECT on all databases (through `sys` and `mysql.user`),
    // read other accounts' statements or password hashes.
    for account in [monitor, global] {
        let monitor_review = review(account);
        assert_eq!(
            (
                monitor_review["identity"]["readsOtherSessions"].clone(),
                monitor_review["identity"]["superuser"].clone(),
                monitor_review["grantable"].clone(),
            ),
            (json!(true), json!(false), json!(true)),
            "{monitor_review}"
        );
        assert!(
            monitor_review["warnings"]
                .to_string()
                .contains("other accounts' statements"),
            "{monitor_review}"
        );
        let refused = test_invoke(
            &window,
            "mcp_sql_grant",
            grant_args(&monitor_review, false, false),
        )
        .unwrap_err();
        assert!(refused.to_string().contains("Acknowledge"), "{refused}");
        reviewed_privileged_reader(
            &desktop,
            &mut mcp,
            &client,
            account,
            desktop("mcp_sql_grant", grant_args(&monitor_review, false, true)),
        );
    }
    let writer_review = review(writer);
    assert_eq!(
        writer_review["identity"]["canWrite"], true,
        "{writer_review}"
    );
    assert!(
        test_invoke(
            &window,
            "mcp_sql_grant",
            grant_args(&writer_review, false, false)
        )
        .is_err()
    );
    let reader_review = review(reader);
    let identity = &reader_review["identity"];
    assert_eq!(
        identity["engine"],
        if mariadb { "mariadb" } else { "mysql" }
    );
    assert!(
        identity["login"]
            .as_str()
            .unwrap()
            .starts_with("ds_acc_reader@"),
        "{reader_review}"
    );
    assert_eq!(identity["superuser"], false);
    assert_eq!(identity["canWrite"], false, "{reader_review}");
    let grant = newest(
        &desktop("mcp_sql_grant", grant_args(&reader_review, false, false)),
        reader,
    );

    // Per-result review: nothing reaches the client before release.
    let run = |mcp: &mut Companion, grant: &str, sql: &str| {
        payload(&mcp.tool("execute_read_query", json!({"grant":grant,"sql":sql})))
    };
    let fetch = |mcp: &mut Companion, id: &str| {
        payload(&mcp.tool("get_query_result", json!({"result":id})))
    };
    let pending = run(
        &mut mcp,
        &grant,
        "SELECT id, label, amount FROM acc_orders ORDER BY id DESC",
    );
    assert_eq!(pending["status"], "pending_review", "{pending}");
    assert!(!pending.to_string().contains("sql-shared-sentinel"));
    let result = pending["result"].as_str().unwrap().to_owned();
    assert_eq!(fetch(&mut mcp, &result)["status"], "pending_review");
    desktop("mcp_sql_release", json!({"resultId":result}));
    let released = fetch(&mut mcp, &result);
    assert_eq!(released["status"], "released", "{released}");
    assert_eq!(
        released["rows"][0][0],
        json!({"kind":"uint64","value":"18446744073709551615"})
    );
    assert_eq!(
        released["rows"][0][2],
        json!({"kind":"decimal","value":"12345678901234567890.0123456789"})
    );
    assert_eq!(released["rows"][0][1]["value"], "sql-shared-sentinel");
    assert!(
        released["statement"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(fetch(&mut mcp, &result)["status"], "delivered");

    // Failures return one generic code until the operator releases the native
    // codes, and a review-mode grant suspends after its budget until resumed.
    let mut failures: HashMap<String, u32> = HashMap::new();
    let mut held = |mcp: &mut Companion, grant: &str, sql: &str| {
        let generic = run(mcp, grant, sql);
        assert_eq!(generic["status"], "failed", "{sql}: {generic}");
        assert_eq!(
            generic["error"]["code"], "held_for_review",
            "{sql}: {generic}"
        );
        assert_eq!(generic["error"]["nativeCode"], Value::Null, "{sql}");
        let id = generic["result"].as_str().unwrap().to_owned();
        let count = failures.entry(grant.to_owned()).or_default();
        *count += 1;
        desktop("mcp_sql_release", json!({"resultId":id}));
        if count.is_multiple_of(8) {
            let state = desktop("mcp_sql_state", json!({}));
            let g = state["grants"]
                .as_array()
                .unwrap()
                .iter()
                .find(|g| g["id"] == grant)
                .unwrap();
            assert_eq!(g["status"], "suspended", "{state}");
            assert_eq!(
                mcp.tool(
                    "execute_read_query",
                    json!({"grant":grant,"sql":"SELECT 1"})
                )["isError"],
                true
            );
            desktop("mcp_sql_resume", json!({"grantId":grant}));
        }
        fetch(mcp, &id)
    };
    let mut refusals = Vec::new();
    let mut native = |mcp: &mut Companion, grant: &str, sql: &str, codes: &[i64]| {
        let failed = held(mcp, grant, sql);
        // MAX_EXECUTION_TIME (3024) and max_statement_time (1969) are timeouts.
        let kind = if sql.contains("information_schema.COLUMNS c") {
            "timeout"
        } else {
            "native_refusal"
        };
        assert_eq!(failed["error"]["code"], kind, "{sql}: {failed}");
        assert!(
            codes.contains(&failed["error"]["nativeCode"].as_i64().unwrap()),
            "{sql}: {failed}"
        );
        refusals.push(format!("{sql} -> {}", failed["error"]));
    };
    // Explicitly approved writers receive the stricter SELECT grammar.
    let writer_grant = newest(
        &desktop("mcp_sql_grant", grant_args(&review(writer), false, true)),
        writer,
    );
    native(&mut mcp, &grant, "SELECT secret FROM acc_private", &[1142]);
    native(
        &mut mcp,
        &grant,
        "SELECT label FROM acc_orders INTO OUTFILE '/tmp/acc-out'",
        &[1045, 1227, 1290],
    );
    native(
        &mut mcp,
        &grant,
        "SELECT COUNT(*) FROM information_schema.COLUMNS a, information_schema.COLUMNS b, information_schema.COLUMNS c",
        if mariadb { &[1969] } else { &[3024] },
    );
    let mut coded = |mcp: &mut Companion, grant: &str, sql: &str, code: &str| {
        let failed = held(mcp, grant, sql);
        assert_eq!(failed["error"]["code"], code, "{sql}: {failed}");
        refusals.push(format!("{sql} -> {}", failed["error"]));
    };
    for sql in [
        "SELECT id FROM acc_orders FOR UPDATE",
        "SELECT acc_stamp()",
        "INSERT INTO acc_orders(id) VALUES (7)",
        "UPDATE acc_orders SET label = 'changed'",
        "DELETE FROM acc_orders",
        "CREATE TABLE acc_made(x INT)",
        "CALL acc_commit()",
    ] {
        coded(&mut mcp, &writer_grant, sql, "unsupported");
    }
    desktop("mcp_sql_revoke", json!({"grantId":writer_grant}));
    for sql in [
        "COMMIT",
        "SET STATEMENT max_statement_time = 0 FOR SELECT SLEEP(5)",
        "EXPLAIN FOR CONNECTION 1",
        "EXPLAIN FORMAT=JSON FOR CONNECTION 1",
        "SHOW EXPLAIN FOR 1",
        "SHOW ANALYZE FOR 1",
        // Other sessions' statement text and the server's logs.
        "SHOW FULL PROCESSLIST",
        "SELECT INFO FROM information_schema.PROCESSLIST",
        "SELECT * FROM performance_schema.events_statements_current",
        "SHOW ENGINE INNODB STATUS",
        "SHOW BINLOG EVENTS",
    ] {
        coded(&mut mcp, &grant, sql, "unsupported");
    }
    // A row over the 1 MiB packet limit fails during the statement, which
    // chose to produce it, so it is held and spends the budget like any
    // statement error (`held` checks the suspension at each eighth failure).
    coded(
        &mut mcp,
        &grant,
        "SELECT IF(1 = 1, REPEAT('x', 2000000), 'small') AS probe",
        "too_large",
    );
    // Admission's MySQL segmenter refuses hints and executable comments first.
    for sql in [
        "SELECT /*+ MAX_EXECUTION_TIME(60000) */ SLEEP(5)",
        "SELECT /*+ SET_VAR(sql_select_limit = 100000) */ id FROM acc_orders",
        "SELECT 1 /*!80000 , SLEEP(5) */",
    ] {
        coded(&mut mcp, &grant, sql, "invalid_request");
    }
    coded(
        &mut mcp,
        &grant,
        "SELECT 1; SELECT 2",
        "multiple_statements",
    );
    coded(&mut mcp, &grant, "SELECT ?", "parameters_unsupported");

    // Row and byte caps hold, with explicit truncation markers.
    let released = |mcp: &mut Companion, sql: &str| {
        let pending = run(mcp, &grant, sql);
        assert_eq!(pending["status"], "pending_review", "{sql}: {pending}");
        desktop("mcp_sql_release", json!({"resultId":pending["result"]}));
        fetch(mcp, pending["result"].as_str().unwrap())
    };
    let rows = released(
        &mut mcp,
        "SELECT 1 FROM information_schema.COLUMNS a, information_schema.COLUMNS b",
    );
    assert_eq!(
        (rows["truncated"].clone(), rows["rowCount"].clone()),
        (json!("rows"), json!(200))
    );
    let bytes = released(
        &mut mcp,
        "SELECT REPEAT('x', 1000) FROM information_schema.COLUMNS LIMIT 10",
    );
    assert_eq!(bytes["truncated"], "bytes", "{bytes}");
    assert_eq!(bytes["rowCount"], 7, "{bytes}");
    // A single row over 16 KiB is decided by the 8 KiB byte cap, not by the
    // connection's packet limit.
    let wide = released(&mut mcp, "SELECT REPEAT('x', 20000) AS wide");
    assert_eq!(
        (wide["truncated"].clone(), wide["rowCount"].clone()),
        (json!("bytes"), json!(0)),
        "{wide}"
    );

    // explain_query plans without executing.
    let plan = payload(&mcp.tool(
        "explain_query",
        json!({"grant":grant,"sql":"SELECT label FROM acc_orders WHERE id > 1"}),
    ));
    assert_eq!(plan["status"], "pending_review", "{plan}");
    desktop("mcp_sql_release", json!({"resultId":plan["result"]}));
    let plan = fetch(&mut mcp, plan["result"].as_str().unwrap());
    assert_eq!(plan["estimateOnly"], true);
    assert!(plan["plan"]["query_block"].is_object(), "{plan}");
    assert!(!plan.to_string().contains("sql-shared-sentinel"));

    // Declined results never reach the client.
    let declined = run(&mut mcp, &grant, "SELECT label FROM acc_orders");
    desktop("mcp_sql_decline", json!({"resultId":declined["result"]}));
    let declined = fetch(&mut mcp, declined["result"].as_str().unwrap());
    assert_eq!(declined["status"], "declined");
    assert!(!declined.to_string().contains("sql-shared-sentinel"));

    // Disconnecting ends the grant. Calls after closure cannot run, queue
    // a disclosure or consume the failure budget.
    let spent = |state: &Value| {
        state["grants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == grant.as_str())
            .unwrap()["failures"]
            .clone()
    };
    let before = spent(&desktop("mcp_sql_state", json!({})));
    block_on(crate::profile_commands::profile_disconnect(
        app.state(),
        app.state(),
        crate::workspaces::Scoped::of(reader_space.clone()),
        crate::workspaces::Scoped::of(reader_space.clone()),
        reader.to_string(),
        reader_session,
    ))
    .unwrap();
    let closed = desktop("mcp_sql_state", json!({}));
    for _ in 0..10 {
        assert_ended(&mut mcp, &grant);
    }
    let state = desktop("mcp_sql_state", json!({}));
    assert_eq!(spent(&state), before, "{state}");
    assert_eq!(state["results"], closed["results"]);
    assert!(
        state["grants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["id"] == grant.as_str() && g["status"] == "ended")
    );
    connect(reader, &reader_space);
    assert_ended(&mut mcp, &grant);
    let fresh = newest(
        &desktop("mcp_sql_grant", grant_args(&review(reader), false, false)),
        reader,
    );
    assert_ne!(fresh, grant);
    let grant = fresh;
    refusals.push(format!(
        "10 calls after closure refused, failures stayed at {before}. Reconnect required a fresh grant."
    ));

    // Revocation cancels a running statement and stops its delivery.
    let started = Instant::now();
    let call = mcp.request(
        "execute_read_query",
        json!({"grant":grant,"sql":"SELECT SLEEP(2.5), label FROM acc_orders"}),
    );
    std::thread::sleep(Duration::from_millis(700));
    desktop("mcp_sql_revoke", json!({"grantId":grant}));
    let revoked = mcp.answer(call);
    assert_eq!(revoked["isError"], true, "{revoked}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "revocation did not cancel"
    );
    assert_eq!(
        mcp.tool(
            "execute_read_query",
            json!({"grant":grant,"sql":"SELECT 1"})
        )["isError"],
        true
    );

    // Automatic release within caps.
    let auto_grant = newest(
        &desktop("mcp_sql_grant", grant_args(&review(reader), true, false)),
        reader,
    );
    let direct = run(&mut mcp, &auto_grant, "SELECT COUNT(*) FROM acc_orders");
    assert_eq!(direct["status"], "released", "{direct}");
    assert_eq!(direct["rows"][0][0], json!({"kind":"int64","value":"2"}));
    // Under a 64 KiB byte cap the same 20000-byte row is returned whole. A
    // connection holds one grant at a time, so this grant replaces the first.
    desktop("mcp_sql_revoke", json!({"grantId":auto_grant}));
    let auto_grant = newest(
        &desktop(
            "mcp_sql_grant",
            json!({"clientId":client,"reviewId":review(reader)["id"],"minutes":15,
                   "caps":{"maxRows":200,"maxBytes":65536,"timeoutSeconds":3},
                   "automaticRelease":true,"consent":true,"acknowledgeWrite":false}),
        ),
        reader,
    );
    let wide = run(&mut mcp, &auto_grant, "SELECT REPEAT('x', 20000) AS wide");
    assert_eq!(
        (wide["status"].clone(), wide["truncated"].clone()),
        (json!("released"), Value::Null),
        "{}",
        wide["status"]
    );
    assert_eq!(
        wide["rows"][0][0]["value"].as_str().map(str::len),
        Some(20000)
    );

    // A grant bound to a connection revision is refused after the profile changes.
    block_on(profiles.run(move |r| {
        let v = r.open(Some(reader))?;
        let draft = id(&v.draft_id)?;
        let mut changed = v.fields;
        changed.name = "Renamed reader".into();
        r.save(draft, changed).map(|_| ())
    }))
    .unwrap();
    assert_eq!(
        mcp.tool(
            "execute_read_query",
            json!({"grant":auto_grant,"sql":"SELECT 1"})
        )["isError"],
        true
    );

    // Production connections are excluded until enabled for this revision.
    let prod_review = review(production);
    assert_eq!(prod_review["grantable"], false);
    let listed = desktop("mcp_sql_state", json!({}));
    let prod = listed["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == production.to_string())
        .unwrap()
        .clone();
    desktop(
        "mcp_sql_production",
        json!({"connectionId":production.to_string(),"revision":prod["revision"],"enabled":true}),
    );
    let prod_grant = newest(
        &desktop(
            "mcp_sql_grant",
            grant_args(&review(production), true, false),
        ),
        production,
    );
    assert_eq!(
        run(&mut mcp, &prod_grant, "SELECT 1 AS one")["status"],
        "released"
    );
    desktop(
        "mcp_sql_production",
        json!({"connectionId":production.to_string(),"revision":prod["revision"],"enabled":false}),
    );
    assert_eq!(
        mcp.tool(
            "execute_read_query",
            json!({"grant":prod_grant,"sql":"SELECT 1"})
        )["isError"],
        true
    );

    // The private journal holds digests and outcomes, never SQL text or values.
    let state = desktop("mcp_sql_state", json!({}));
    let journal = state["activity"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(journal.contains("sha256:"));
    assert!(!journal.contains("SELECT") && !journal.contains("sentinel"));

    drop(mcp.input);
    assert!(mcp.child.wait().unwrap().success());
    fs::write(root.join("refusals.txt"), refusals.join("\n")).unwrap();
    fs::write(root.join("passed"), []).unwrap();
}
