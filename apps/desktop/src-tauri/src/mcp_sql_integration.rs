//! Client-submitted SQL through the real `datastratum-mcp` companion, the
//! desktop's real commands, saved TLS profiles and a disposable PostgreSQL.
//! Run by `scripts/mcp_sql_acceptance.py`.
use crate::{
    editor_commands::test_invoke,
    mcp_clients::*,
    native_entry::EntryChoice,
    profile_fixture::fields,
    profiles::{Profiles, id},
    workbench::Workbench,
};
use datastratum_core::{ProfileEnvironment, ProfileFields, ProfileStorage, WorkbenchContext};
use datastratum_credentials::SecretValue;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};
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
fn payload(result: &Value) -> Value {
    assert_ne!(result["isError"], true, "{result}");
    serde_json::from_str(&text(result)).unwrap()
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

#[test]
#[ignore = "Run scripts/mcp_sql_acceptance.py with the disposable TLS PostgreSQL fixture"]
fn external_client_sql_is_reviewed_and_natively_restricted() {
    let root = PathBuf::from(env::var_os("DS_MCP_ACCEPTANCE_ROOT").unwrap());
    let directory = root.join("state");
    fs::create_dir(&directory).unwrap();
    let binary = env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("datastratum-mcp");
    let app = mock_builder()
        .manage(Profiles::with_fixture_ca(
            directory.clone(),
            fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        ))
        .manage(crate::LaunchMode {
            smoke_test: false,
            connected_smoke: false,
        })
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(McpClients::with_bridge(directory.clone(), binary.clone()))
        .invoke_handler(tauri::generate_handler![
            mcp_clients_state,
            mcp_clients_confirm,
            mcp_sql_state,
            mcp_sql_inspect,
            mcp_sql_grant,
            mcp_sql_revoke,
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

    // Pair the real companion. The native code window is the operator's copy;
    // the test reads the same pending code from the desktop registry.
    let mut child = Command::new(&binary)
        .args(["serve", "--transport", "stdio", "--state-dir"])
        .arg(&directory)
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
    let (request, code) = app
        .state::<McpClients>()
        .fixture_pairing_code()
        .expect("pending pairing");
    assert_eq!(mcp.tool("list_sql_grants", json!({}))["isError"], true);
    desktop(
        "mcp_clients_confirm",
        json!({"requestId":request,"code":code}),
    );
    let client = request;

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

    // The review states the native login and refuses superusers.
    let review = |connection: Uuid| {
        desktop(
            "mcp_sql_inspect",
            json!({"clientId":client,"connectionId":connection.to_string()}),
        )
    };
    let owner_review = review(owner);
    assert_eq!(owner_review["identity"]["superuser"], true);
    assert_eq!(owner_review["grantable"], false);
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
            grant_args(&owner_review, false, true)
        )
        .is_err()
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
    let grant = state["grants"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(state["grants"][0]["role"], "ds_shell_reader");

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
            assert_eq!(state["grants"][0]["status"], "suspended", "{state}");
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

    // Connection A (reader) closes while B (writer) stays open: A's grant fails closed
    // and never reaches B. Reopening the same revision makes it usable again.
    block_on(crate::profile_commands::profile_disconnect(
        app.state(),
        crate::workspaces::Scoped::of(reader_space.clone()),
        crate::workspaces::Scoped::of(reader_space.clone()),
        reader.to_string(),
        reader_session.clone(),
    ))
    .unwrap();
    // The client receives only the error kind; the explanation stays with the operator.
    let refused = payload(&mcp.tool(
        "execute_read_query",
        json!({"grant":auto_grant,"sql":"SELECT current_user"}),
    ));
    assert_eq!(refused["status"], "failed", "{refused}");
    assert_eq!(refused["error"]["code"], "unavailable", "{refused}");
    assert!(!refused.to_string().contains("Open this saved connection"));
    let state = desktop("mcp_sql_state", json!({}));
    let closed = state["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == refused["result"])
        .unwrap();
    assert!(
        closed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Open this saved connection"),
        "{closed}"
    );
    assert!(matches!(
        block_on(writer_space.workbench.context(false)),
        Ok(WorkbenchContext::Connected { .. })
    ));
    reader_session = connect(reader, &reader_space);
    assert!(!reader_session.is_empty());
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
