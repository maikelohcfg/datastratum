use super::*;
use crate::{
    data_movement::{self, DataMovement},
    editor_commands::test_invoke,
    mysql_profile_tests::draft_as,
    native_entry::EntryChoice,
    profiles::{Profiles, id},
    sqlserver::SqlServer,
    workspaces::Workspaces,
};
use datastratum_core::{ProfileEngine, ProfileStorage, ProfileTransport, WorkbenchContext};
use datastratum_credentials::SecretValue;
use serde_json::{Value as Json, json};
use std::{env, path::PathBuf, time::Instant};
use tauri::{
    Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};

#[test]
#[ignore = "requires disposable PostgreSQL and TLS MariaDB or MySQL fixtures seeded for data movement"]
fn reviewed_cross_engine_copy_and_migration() {
    let fixture = PathBuf::from(env::var_os("DS_MOVEMENT_MYSQL_FIXTURE").unwrap());
    let family = if env::var("DS_MOVEMENT_MYSQL_FAMILY").as_deref() == Ok("mysql") {
        ProfileEngine::Mysql
    } else {
        ProfileEngine::Mariadb
    };
    let private = tempfile::tempdir().unwrap();
    let profiles = Profiles::new(private.path().to_owned());
    let app = mock_builder()
        .manage(profiles.clone())
        .manage(Workspaces::single(Workbench::new(None)))
        .manage(SqlServer::new(false))
        .manage(DataMovement::open(private.path()))
        .invoke_handler(tauri::generate_handler![
            data_movement::data_movement_endpoints,
            data_movement::data_movement_objects,
            data_movement::data_movement_review,
            data_movement::data_movement_start,
            data_movement::data_movement_status,
            data_movement::data_movement_verify,
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let pg_schema = format!("movement_fixture_{}", uuid::Uuid::new_v4().simple());
    let (pg, other, pg_schema, mysql_schema, pg_owner, mysql_owner) = block_on(async {
        let workspaces = app.state::<Workspaces>();
        let root = workspaces.sole();
        let username = env::var("PGUSER").unwrap();
        let pg_owner = profiles
            .run(move |registry| {
                let draft = registry.open_engine(None, Some(ProfileEngine::Postgresql))?;
                let draft_id = id(&draft.draft_id)?;
                let mut fields = draft.fields;
                fields.name = "Movement PostgreSQL fixture".into();
                fields.host = env::var("PGHOST").unwrap();
                fields.port = env::var("PGPORT").unwrap().parse().unwrap();
                fields.database = env::var("PGDATABASE").unwrap();
                fields.username = username;
                fields.transport = Some(ProfileTransport::Plain);
                fields.storage = ProfileStorage::Session;
                let secret = SecretValue::new(env::var("PGPASSWORD").unwrap().into_bytes());
                registry.accept_entry(
                    draft_id,
                    fields.clone(),
                    Some(EntryChoice {
                        secret,
                        storage: ProfileStorage::Session,
                    }),
                )?;
                let saved = registry.save(draft_id, fields)?;
                Ok((id(saved.profile_id.as_deref().unwrap())?, saved.revision))
            })
            .await
            .unwrap();
        let material = profiles
            .run(move |registry| registry.saved_material(pg_owner))
            .await
            .unwrap();
        let fields = material.fields.clone();
        let mut pg_live = material.connect(None).await.unwrap();
        begin(&mut pg_live.session, true).await.unwrap();
        command(
            &mut pg_live.session,
            "DECLARE ds_movement_source NO SCROLL CURSOR FOR
             SELECT i, to_json(repeat('x', 320000)) FROM generate_series(1,16) AS i",
        )
        .await
        .unwrap();
        let inline = blobs::fetch_headers(&mut pg_live.session).await.unwrap();
        assert_eq!(inline.len(), 16);
        for (i, row) in inline.into_iter().enumerate() {
            assert!(
                matches!(row.as_slice(), [Value::Int64(id), Value::Json(data)]
                if id == &(i + 1).to_string() && data.len() == 320002)
            );
        }
        command(&mut pg_live.session, "ROLLBACK").await.unwrap();
        command(&mut pg_live.session, &format!("CREATE SCHEMA {pg_schema}"))
            .await
            .unwrap();
        for statement in [
            "CREATE TABLE public.movement_fixture_source (id BIGINT PRIMARY KEY, amount NUMERIC(18,4) NOT NULL, label VARCHAR(80), payload BYTEA, stamp TIMESTAMP(6))",
            "INSERT INTO public.movement_fixture_source VALUES (1,1234567890.1234,NULL,decode('00ff','hex'),NULL), (2,0.0000,'',decode('','hex'),'2026-12-07 09:23:45.123456'), (9007199254740993,-0.0001,'λ📦',NULL,'2026-12-07 12:00:00')",
            "CREATE TABLE public.movement_fixture_return (LIKE public.movement_fixture_source INCLUDING ALL)",
            // PostgreSQL sends six fraction digits even for timestamp(0).
            "CREATE TABLE public.movement_whole_seconds (id BIGINT PRIMARY KEY, stamp TIMESTAMP(0))",
            "INSERT INTO public.movement_whole_seconds VALUES (1,'2026-12-07 09:23:45'), (2,NULL)",
            "CREATE TABLE public.movement_large_source (id BIGINT PRIMARY KEY, label TEXT NOT NULL, payload BYTEA NOT NULL)",
            "INSERT INTO public.movement_large_source SELECT id, repeat('λ📦Z', 149796) || 'end ', decode(repeat('00ff80a5', 262144), 'hex') FROM generate_series(1,2) AS id",
            "CREATE TABLE public.movement_large_return (LIKE public.movement_large_source INCLUDING ALL)",
            "CREATE TABLE public.movement_fixture_parent (id BIGINT PRIMARY KEY, label VARCHAR(40) NOT NULL DEFAULT 'seed')",
            "CREATE TABLE public.movement_fixture_child (id BIGINT PRIMARY KEY, parent_id BIGINT NOT NULL REFERENCES public.movement_fixture_parent(id) ON DELETE RESTRICT ON UPDATE RESTRICT, label VARCHAR(40) NOT NULL DEFAULT 'test', note VARCHAR(30))",
            "CREATE INDEX movement_fixture_by_parent ON public.movement_fixture_child(parent_id)",
            "INSERT INTO public.movement_fixture_parent (id) VALUES (1)",
            "INSERT INTO public.movement_fixture_child (id,parent_id) VALUES (2,1)",
            "CREATE TABLE public.movement_text_input (tenant INTEGER NOT NULL, code VARCHAR(32) NOT NULL, label VARCHAR(32) NOT NULL, PRIMARY KEY (tenant, code))",
            "INSERT INTO public.movement_text_input VALUES (7,'case','source case'),(7,'Pad ','source pad'),(8,'Case','different tenant'),(9,'keep','source label')",
            "CREATE TABLE public.movement_text_repeat (seq INTEGER PRIMARY KEY, tenant INTEGER NOT NULL, code VARCHAR(32) NOT NULL, label VARCHAR(32) NOT NULL)",
            "INSERT INTO public.movement_text_repeat SELECT id,1,'other-' || id,'filler' FROM generate_series(2,271) AS id",
            "INSERT INTO public.movement_text_repeat VALUES (1,0,'A','first'),(272,0,'a','last')",
            "CREATE TABLE public.movement_uuid_input (token UUID NOT NULL, code VARCHAR(32) NOT NULL, label VARCHAR(32) NOT NULL, PRIMARY KEY (token,code))",
            "CREATE TABLE public.movement_uuid_return (LIKE public.movement_uuid_input INCLUDING ALL)",
            "INSERT INTO public.movement_uuid_input VALUES ('AA000000-0000-4000-8000-000000000001','Case','source label'),('aa000000-0000-4000-8000-000000000001','Pad ','source pad'),('aa000000-0000-4000-8000-000000000002','Case','source uuid')",
            "INSERT INTO public.movement_uuid_return VALUES ('aa000000-0000-4000-8000-000000000001','Case','local uuid'),('aa000000-0000-4000-8000-000000000001','Pad','local pad')",
        ] {
            let statement = statement.replace("public.", &format!("{pg_schema}."));
            command(&mut pg_live.session, &statement).await.unwrap();
        }
        let WorkbenchContext::Connected { target: pg_target } = root
            .workbench
            .connect_saved(pg_live, pg_owner, fields, &profiles)
            .await
            .unwrap()
        else {
            panic!("PostgreSQL did not connect");
        };
        let second = workspaces.open().unwrap();
        let draft = draft_as(&app, &fixture, family, true, "ds_movement").await;
        let mysql_owner = profiles
            .run(move |registry| {
                let saved = registry.save(id(&draft.draft_id)?, draft.fields)?;
                Ok((id(saved.profile_id.as_deref().unwrap())?, saved.revision))
            })
            .await
            .unwrap();
        let material = profiles
            .run(move |registry| registry.saved_material(mysql_owner))
            .await
            .unwrap();
        let fields = material.fields.clone();
        let client = material.connect_mysql().await.unwrap();
        let WorkbenchContext::Connected {
            target: mysql_target,
        } = second
            .workbench
            .connect_mysql(client, mysql_owner, fields, &profiles)
            .await
            .unwrap()
        else {
            panic!("MySQL-family server did not connect");
        };
        (
            json!({"workspaceId":root.key(),"sessionId":pg_target.session_id}),
            json!({"workspaceId":second.key(),"sessionId":mysql_target.session_id}),
            pg_schema,
            mysql_target.database,
            pg_owner,
            mysql_owner,
        )
    });
    let endpoints = call(&window, "data_movement_endpoints", json!({}));
    assert_eq!(endpoints.as_array().unwrap().len(), 2);
    for (endpoint, schema, table) in [
        (&pg, pg_schema.as_str(), "movement_fixture_source"),
        (&other, mysql_schema.as_str(), "movement_fixture_target"),
    ] {
        let listing = call(
            &window,
            "data_movement_objects",
            json!({"endpoint":endpoint,"after":null}),
        );
        assert!(
            listing["objects"]
                .as_array()
                .unwrap()
                .contains(&json!({"schema":schema,"name":table}))
        );
    }
    let large_requests = [
        json!({
            "mode":"copy","source":pg,"destination":other,"sourceObjects":[],
            "tables":[{
                "source":{"schema":pg_schema,"name":"movement_large_source"},
                "destination":{"schema":mysql_schema,"name":"movement_large_target"},
                "action":"copy","writeMode":"insert_missing","matchColumns":["id"],
            }]
        }),
        json!({
            "mode":"copy","source":other,"destination":pg,"sourceObjects":[],
            "tables":[{
                "source":{"schema":mysql_schema,"name":"movement_large_target"},
                "destination":{"schema":pg_schema,"name":"movement_large_return"},
                "action":"copy","writeMode":"insert_missing","matchColumns":["id"],
            }]
        }),
    ];
    // A MySQL DATETIME without fraction digits accepts the whole-second values.
    let whole_seconds = json!({
        "mode":"copy","source":pg,"destination":other,"sourceObjects":[],
        "tables":[{
            "source":{"schema":pg_schema,"name":"movement_whole_seconds"},
            "destination":{"schema":mysql_schema,"name":"movement_whole_seconds"},
            "action":"copy","writeMode":"insert_missing","matchColumns":["id"],
        }]
    });
    for (inserted, skipped) in [("2", "0"), ("0", "2")] {
        let receipt = run_review(&window, whole_seconds.clone(), inserted, 0);
        assert_eq!(receipt["tables"][0]["rowsInserted"], inserted);
        assert_eq!(receipt["tables"][0]["rowsSkipped"], skipped);
    }
    for request in &large_requests {
        let receipt = run_review(&window, request.clone(), "2", 0);
        assert_eq!(receipt["tables"][0]["rowsInserted"], "2");
        assert_eq!(receipt["tables"][0]["rowsSkipped"], "0");
    }
    block_on(async {
        let material = profiles
            .run(move |registry| registry.saved_material(mysql_owner))
            .await
            .unwrap();
        let mut edit = material
            .connect_mysql()
            .await
            .unwrap()
            .into_editor()
            .await
            .unwrap();
        let operation = uuid::Uuid::new_v4();
        edit.cancel_handle().arm(operation).unwrap();
        let result = edit.execute(operation, &format!(
            "UPDATE {mysql_schema}.movement_large_target SET label='family-local edit', payload=0x00FE
             WHERE id=1 AND BINARY label=CONCAT(REPEAT(0xCEBBF09F93A65A, 149796), 0x656E6420) AND payload=REPEAT(0x00FF80A5, 262144)"
        )).await;
        assert_eq!(result.error, None);
        assert_eq!(result.affected_rows, Some(1));

        let material = profiles
            .run(move |registry| registry.saved_material(pg_owner))
            .await
            .unwrap();
        let mut live = material.connect(None).await.unwrap();
        let changed = query(&mut live.session, &format!(
            "UPDATE {pg_schema}.movement_large_return AS target SET label='pg-local edit', payload=decode('00fd','hex')
             FROM {pg_schema}.movement_large_source AS original WHERE target.id=1 AND original.id=target.id
             AND convert_to(target.label, 'UTF8')=convert_to(original.label, 'UTF8') AND target.payload=original.payload
             RETURNING target.id"
        ), &[], 1).await.unwrap();
        assert_eq!(changed, vec![vec![Value::Int64("1".into())]]);
    });
    for request in large_requests {
        let receipt = run_review(&window, request, "0", 0);
        assert_eq!(receipt["tables"][0]["rowsInserted"], "0");
        assert_eq!(receipt["tables"][0]["rowsUpdated"], "0");
        assert_eq!(receipt["tables"][0]["rowsSkipped"], "2");
    }
    run_review(
        &window,
        json!({
            "mode":"copy","source":pg,"destination":other,
            "sourceObjects":[{"schema":pg_schema,"name":"movement_fixture_source"}],
            "destinationObject":{"schema":mysql_schema,"name":"movement_fixture_target"},
            "destinationNamespace":null,"mappings":null
        }),
        "3",
        0,
    );
    run_review(
        &window,
        json!({
            "mode":"copy","source":other,"destination":pg,
            "sourceObjects":[{"schema":mysql_schema,"name":"movement_fixture_target"}],
            "destinationObject":{"schema":pg_schema,"name":"movement_fixture_return"},
            "destinationNamespace":null,"mappings":null
        }),
        "3",
        0,
    );
    for (source, schema, from, destination, target_schema, to) in [
        (
            &pg,
            pg_schema.as_str(),
            "movement_fixture_source",
            &other,
            mysql_schema.as_str(),
            "movement_fixture_target",
        ),
        (
            &other,
            mysql_schema.as_str(),
            "movement_fixture_target",
            &pg,
            pg_schema.as_str(),
            "movement_fixture_return",
        ),
    ] {
        let review = call(
            &window,
            "data_movement_review",
            json!({"request":{
                "mode":"copy","source":source,"destination":destination,"sourceObjects":[],
                "destinationObject":null,"destinationNamespace":null,"mappings":null,
                "tables":[{
                    "source":{"schema":schema,"name":from},
                    "destination":{"schema":target_schema,"name":to},
                    "action":"copy","writeMode":"insert_missing","matchColumns":["id"],"mappings":null
                }]
            }}),
        );
        assert_eq!(review["issues"], json!([]), "{}", review["issues"]);
        let id = review["id"].as_str().unwrap();
        app.state::<DataMovement>()
            .lose_acknowledgement_for(uuid::Uuid::parse_str(id).unwrap());
        let (receipt, _) = reach_boundary(&window, &review);
        assert_eq!(receipt["phase"], "outcome_unknown", "{receipt:?}");
        let checked = call(
            &window,
            "data_movement_verify",
            json!({"reviewId":id,"destination":destination}),
        );
        assert_eq!(checked["phase"], "outcome_unknown");
        assert_eq!(checked["rowsCommitted"], "0");
        assert_eq!(checked["rowsVerified"], "0");
        assert_eq!(checked["resumable"], false);
        assert_eq!(checked["destinationObservation"]["matched"], 3);
        assert_eq!(checked["destinationObservation"]["different"], 0);
        assert_eq!(checked["destinationObservation"]["missing"], 0);
    }
    run_review(
        &window,
        json!({
            "mode":"migrate","source":pg,"destination":other,
            "sourceObjects":[{"schema":pg_schema,"name":"movement_fixture_child"}],
            "destinationObject":null,"destinationNamespace":mysql_schema,"mappings":null
        }),
        "2",
        4,
    );
    let skipped = run_review(
        &window,
        json!({
            "mode":"copy","source":pg,"destination":other,"sourceObjects":[],
            "destinationObject":null,"destinationNamespace":null,"mappings":null,
            "tables":[{
                "source":{"schema":pg_schema,"name":"movement_fixture_source"},
                "destination":{"schema":mysql_schema,"name":"movement_fixture_target"},
                "action":"copy","writeMode":"insert_missing","matchColumns":["id"],"mappings":null
            }]
        }),
        "0",
        0,
    );
    assert_eq!(skipped["tables"][0]["rowsSkipped"], "3");
    let updated = run_review(
        &window,
        json!({
            "mode":"copy","source":other,"destination":pg,"sourceObjects":[],
            "destinationObject":null,"destinationNamespace":null,"mappings":null,
            "tables":[{
                "source":{"schema":mysql_schema,"name":"movement_fixture_target"},
                "destination":{"schema":pg_schema,"name":"movement_fixture_return"},
                "action":"copy","writeMode":"update_only","matchColumns":["id"],"mappings":null
            }]
        }),
        "3",
        0,
    );
    assert_eq!(updated["tables"][0]["rowsUpdated"], "3");
    let keyed_request =
        |source: &str, target: &str, schema: &str, destination: &Json, keys: [&str; 2]| {
            json!({
                "mode":"copy","source":pg,"destination":destination,"sourceObjects":[],
                "tables":[{
                    "source":{"schema":pg_schema,"name":source},
                    "destination":{"schema":schema,"name":target},
                    "action":"copy","writeMode":"insert_missing","matchColumns":keys,
                }]
            })
        };
    for (target, inserted, skipped) in [
        ("movement_text_binary", "3", "1"),
        ("movement_text_folded", "1", "3"),
    ] {
        let request = keyed_request(
            "movement_text_input",
            target,
            &mysql_schema,
            &other,
            ["tenant", "code"],
        );
        let first = run_review(&window, request.clone(), inserted, 0);
        assert_eq!(first["tables"][0]["rowsSkipped"], skipped);
        let second = run_review(&window, request, "0", 0);
        assert_eq!(second["tables"][0]["rowsSkipped"], "4");
    }
    let request = keyed_request(
        "movement_text_repeat",
        "movement_text_folded",
        &mysql_schema,
        &other,
        ["tenant", "code"],
    );
    let (duplicate, _) = run_to_boundary(&window, request);
    assert_eq!(duplicate["phase"], "failed", "{duplicate}");
    assert_eq!(duplicate["rowsCommitted"], "0", "{duplicate}");
    assert!(
        duplicate["message"]
            .as_str()
            .unwrap()
            .contains("same mapped match key"),
        "{duplicate}"
    );

    let uuid = keyed_request(
        "movement_uuid_input",
        "movement_uuid_return",
        &pg_schema,
        &pg,
        ["token", "code"],
    );
    assert_eq!(
        run_review(&window, uuid.clone(), "2", 0)["tables"][0]["rowsSkipped"],
        "1"
    );
    assert_eq!(
        run_review(&window, uuid, "0", 0)["tables"][0]["rowsSkipped"],
        "3"
    );
    if family == ProfileEngine::Mariadb {
        let uuid = keyed_request(
            "movement_uuid_input",
            "movement_uuid_text",
            &mysql_schema,
            &other,
            ["token", "code"],
        );
        assert_eq!(
            run_review(&window, uuid.clone(), "2", 0)["tables"][0]["rowsSkipped"],
            "1"
        );
        assert_eq!(
            run_review(&window, uuid, "0", 0)["tables"][0]["rowsSkipped"],
            "3"
        );
    }
    run_review(
        &window,
        json!({
            "mode":"migrate","source":other,"destination":pg,
            "sourceObjects":[{"schema":mysql_schema,"name":"movement_mysql_child"}],
            "destinationObject":null,"destinationNamespace":pg_schema,"mappings":null
        }),
        "2",
        4,
    );
    block_on(async {
        let material = profiles
            .run(move |registry| registry.saved_material(pg_owner))
            .await
            .unwrap();
        let mut live = material.connect(None).await.unwrap();
        let difference = query(&mut live.session, &format!("SELECT COUNT(*) FROM ((TABLE {pg_schema}.movement_fixture_source EXCEPT ALL TABLE {pg_schema}.movement_fixture_return) UNION ALL (TABLE {pg_schema}.movement_fixture_return EXCEPT ALL TABLE {pg_schema}.movement_fixture_source)) AS discrepancies"), &[], 1).await.unwrap();
        assert_eq!(difference, vec![vec![Value::Int64("0".into())]]);
        let large = query(&mut live.session, &format!(
            "SELECT target.id, octet_length(target.label), octet_length(target.payload),
                    convert_to(target.label, 'UTF8')=convert_to(original.label, 'UTF8') AND target.payload=original.payload,
                    target.label='pg-local edit' AND target.payload=decode('00fd','hex')
             FROM {pg_schema}.movement_large_return AS target
             LEFT JOIN {pg_schema}.movement_large_source AS original USING (id) ORDER BY target.id"
        ), &[], 2).await.unwrap();
        assert_eq!(
            large,
            vec![
                vec![
                    Value::Int64("1".into()),
                    Value::Int64("13".into()),
                    Value::Int64("2".into()),
                    Value::Bool(false),
                    Value::Bool(true)
                ],
                vec![
                    Value::Int64("2".into()),
                    Value::Int64("1048576".into()),
                    Value::Int64("1048576".into()),
                    Value::Bool(true),
                    Value::Bool(false)
                ],
            ]
        );
        let labels = query(
            &mut live.session,
            &format!("SELECT label FROM {pg_schema}.movement_uuid_return ORDER BY label"),
            &[],
            4,
        )
        .await
        .unwrap();
        assert_eq!(
            labels,
            ["local pad", "local uuid", "source pad", "source uuid"]
                .map(|label| vec![Value::Text(label.into())])
        );
        let migrated = query(&mut live.session, &format!("SELECT p.label,c.label FROM {pg_schema}.movement_mysql_child c JOIN {pg_schema}.movement_mysql_parent p ON p.id=c.parent_id"), &[], 1).await.unwrap();
        assert_eq!(
            migrated,
            vec![vec![
                Value::Text("source".into()),
                Value::Text("child".into())
            ]]
        );
    });
}

fn call(window: &WebviewWindow<MockRuntime>, name: &str, arguments: Json) -> Json {
    test_invoke(window, name, arguments).unwrap_or_else(|error| panic!("{name} returned {error}"))
}

fn run_review(window: &WebviewWindow<MockRuntime>, request: Json, rows: &str, steps: u64) -> Json {
    let (receipt, args) = run_to_boundary(window, request);
    assert_eq!(receipt["phase"], "verified", "{}", receipt["message"]);
    assert_eq!(receipt["rowsCommitted"], rows);
    assert_eq!(receipt["rowsVerified"], rows);
    assert_eq!(receipt["stepsCommitted"], steps);
    assert_eq!(receipt["stepsVerified"], steps);
    assert_eq!(call(window, "data_movement_start", args), receipt);
    receipt
}

fn run_to_boundary(window: &WebviewWindow<MockRuntime>, request: Json) -> (Json, Json) {
    let review = call(window, "data_movement_review", json!({"request":request}));
    assert_eq!(review["issues"], json!([]), "{}", review["issues"]);
    reach_boundary(window, &review)
}

fn reach_boundary(window: &WebviewWindow<MockRuntime>, review: &Json) -> (Json, Json) {
    let args = json!({"reviewId":review["id"]});
    let mut previous = call(window, "data_movement_start", args.clone());
    assert_eq!(previous["phase"], "running");
    let started = Instant::now();
    let mut last_progress = started;
    loop {
        let receipt = call(window, "data_movement_status", args.clone());
        if receipt["phase"] != "running" {
            return (receipt, args);
        }
        if [
            "phase",
            "message",
            "rowsCommitted",
            "rowsVerified",
            "stepsCommitted",
            "stepsVerified",
        ]
        .into_iter()
        .any(|field| receipt[field] != previous[field])
        {
            last_progress = Instant::now();
        }
        assert!(
            last_progress.elapsed() < Duration::from_secs(45)
                && started.elapsed() < Duration::from_secs(180),
            "Fixture timed out during {} from {} to {} in {}. Committed {} rows and {} steps. Last stage was {}.",
            review["request"]["mode"],
            review["request"]["sourceObjects"],
            review["request"]["destinationObject"],
            review["request"]["destinationNamespace"],
            receipt["rowsCommitted"],
            receipt["stepsCommitted"],
            receipt["message"],
        );
        previous = receipt;
        std::thread::sleep(Duration::from_millis(25));
    }
}

async fn save_profile(
    profiles: &Profiles,
    username: String,
    password: String,
) -> (uuid::Uuid, u32) {
    profiles
        .run(move |registry| {
            let draft = registry.open_engine(None, Some(ProfileEngine::Postgresql))?;
            let draft_id = id(&draft.draft_id)?;
            let mut fields = draft.fields;
            fields.name = format!("Movement guard {username}");
            fields.host = env::var("PGHOST").unwrap();
            fields.port = env::var("PGPORT").unwrap().parse().unwrap();
            fields.database = env::var("PGDATABASE").unwrap();
            fields.username = username;
            fields.transport = Some(ProfileTransport::Plain);
            fields.storage = ProfileStorage::Session;
            registry.accept_entry(
                draft_id,
                fields.clone(),
                Some(EntryChoice {
                    secret: SecretValue::new(password.into_bytes()),
                    storage: ProfileStorage::Session,
                }),
            )?;
            let saved = registry.save(draft_id, fields)?;
            Ok((id(saved.profile_id.as_deref().unwrap())?, saved.revision))
        })
        .await
        .unwrap()
}

/// Two workbench sessions on the PostgreSQL fixture from `PG*`, after running
/// `setup` as that role with `{s}` replaced by a new schema. The source session
/// can log in as another role that `setup` creates.
fn postgres_pair(
    setup: &[&str],
    source_login: Option<(&str, &str)>,
) -> (
    tauri::App<MockRuntime>,
    WebviewWindow<MockRuntime>,
    Json,
    Json,
    String,
) {
    let private = tempfile::tempdir().unwrap().keep();
    let profiles = Profiles::new(private.clone());
    let app = mock_builder()
        .manage(profiles.clone())
        .manage(Workspaces::single(Workbench::new(None)))
        .manage(SqlServer::new(false))
        .manage(DataMovement::open(&private))
        .invoke_handler(tauri::generate_handler![
            data_movement::data_movement_endpoints,
            data_movement::data_movement_objects,
            data_movement::data_movement_review,
            data_movement::data_movement_start,
            data_movement::data_movement_status,
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let schema = format!("movement_guard_{}", uuid::Uuid::new_v4().simple());
    let (source, destination) = block_on(async {
        let workspaces = app.state::<Workspaces>();
        let owner = save_profile(
            &profiles,
            env::var("PGUSER").unwrap(),
            env::var("PGPASSWORD").unwrap(),
        )
        .await;
        let material = profiles
            .run(move |registry| registry.saved_material(owner))
            .await
            .unwrap();
        let mut live = material.connect(None).await.unwrap();
        command(&mut live.session, &format!("CREATE SCHEMA {schema}"))
            .await
            .unwrap();
        for statement in setup {
            command(&mut live.session, &statement.replace("{s}", &schema))
                .await
                .unwrap();
        }
        let source_owner = match source_login {
            Some((user, password)) => save_profile(&profiles, user.into(), password.into()).await,
            None => owner,
        };
        let mut endpoints = Vec::new();
        for (workspace, profile) in [
            (workspaces.sole(), source_owner),
            (workspaces.open().unwrap(), owner),
        ] {
            let material = profiles
                .run(move |registry| registry.saved_material(profile))
                .await
                .unwrap();
            let fields = material.fields.clone();
            let live = material.connect(None).await.unwrap();
            let WorkbenchContext::Connected { target } = workspace
                .workbench
                .connect_saved(live, profile, fields, &profiles)
                .await
                .unwrap()
            else {
                panic!("PostgreSQL did not connect");
            };
            endpoints.push(json!({"workspaceId":workspace.key(),"sessionId":target.session_id}));
        }
        (endpoints.remove(0), endpoints.remove(0))
    });
    (app, window, source, destination, schema)
}

fn drop_schema(schema: &str, role: Option<&str>) {
    let mut config = datastratum_postgres::Config::new();
    config
        .host(env::var("PGHOST").unwrap())
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname(env::var("PGDATABASE").unwrap())
        .user(env::var("PGUSER").unwrap())
        .password(env::var("PGPASSWORD").unwrap());
    block_on(async {
        let mut session = Session::connect_loopback_fixture(config).await.unwrap();
        command(&mut session, &format!("DROP SCHEMA {schema} CASCADE"))
            .await
            .unwrap();
        if let Some(role) = role {
            for statement in [format!("DROP OWNED BY {role}"), format!("DROP ROLE {role}")] {
                command(&mut session, &statement).await.unwrap();
            }
        }
    });
}

fn table_request(
    source: &Json,
    destination: &Json,
    schema: &str,
    from: &str,
    to: &str,
    mode: &str,
) -> Json {
    json!({
        "mode":"copy","source":source,"destination":destination,"sourceObjects":[],
        "destinationObject":null,"destinationNamespace":null,"mappings":null,
        "tables":[{
            "source":{"schema":schema,"name":from},
            "destination":{"schema":schema,"name":to},
            "action":"copy","writeMode":mode,"mappings":null
        }]
    })
}

#[test]
#[ignore = "requires the disposable PostgreSQL development fixture as its owner role"]
fn row_security_and_foreign_key_actions_stop_postgres_transfers() {
    // Superusers bypass row-level security, so the source reads as a plain role.
    let role = format!("movement_guard_{}", uuid::Uuid::new_v4().simple());
    let password = uuid::Uuid::new_v4().simple().to_string();
    let create_role = format!("CREATE ROLE {role} LOGIN PASSWORD '{password}'");
    let connect = format!(
        "GRANT CONNECT ON DATABASE {} TO {role}",
        env::var("PGDATABASE").unwrap()
    );
    let grants = format!("GRANT USAGE ON SCHEMA {{s}} TO {role}");
    let select = format!("GRANT SELECT ON ALL TABLES IN SCHEMA {{s}} TO {role}");
    let (_app, window, source, destination, schema) = postgres_pair(
        &[
            &create_role,
            &connect,
            "CREATE TABLE {s}.secret (id BIGINT PRIMARY KEY, owner TEXT NOT NULL, amount INTEGER NOT NULL)",
            "INSERT INTO {s}.secret VALUES (1,'visible',10),(2,'hidden',20),(3,'hidden',30)",
            "CREATE TABLE {s}.secret_copy (LIKE {s}.secret INCLUDING ALL)",
            "ALTER TABLE {s}.secret ENABLE ROW LEVEL SECURITY",
            "CREATE POLICY only_visible ON {s}.secret USING (owner = 'visible')",
            "CREATE TABLE {s}.parent (id BIGINT PRIMARY KEY, code TEXT NOT NULL UNIQUE, note TEXT NOT NULL)",
            "CREATE TABLE {s}.child (id BIGINT PRIMARY KEY, code TEXT CONSTRAINT child_follows REFERENCES {s}.parent(code) ON UPDATE CASCADE)",
            "CREATE TABLE {s}.incoming (LIKE {s}.parent INCLUDING ALL)",
            "INSERT INTO {s}.parent VALUES (1,'A','old')",
            "INSERT INTO {s}.child VALUES (10,'A')",
            "INSERT INTO {s}.incoming VALUES (1,'B','new')",
            &grants,
            &select,
        ],
        Some((&role, &password)),
    );
    // The policy shows this role one row. The transfer must refuse instead of copying it.
    let refused = call(
        &window,
        "data_movement_review",
        json!({"request":table_request(&source, &destination, &schema, "secret", "secret_copy", "append")}),
    );
    assert_eq!(
        refused["issues"],
        json!([format!(
            "{schema}.secret. Row-level security on {schema}.secret would hide rows from this PostgreSQL role, so a transfer cannot read all of the table. Connect with a role that its policies do not apply to, such as the table owner or a role with BYPASSRLS."
        )]),
    );

    let review = call(
        &window,
        "data_movement_review",
        json!({"request":table_request(&source, &destination, &schema, "incoming", "parent", "upsert")}),
    );
    let issues = review["tables"][0]["issues"].as_array().unwrap();
    assert_eq!(issues.len(), 1, "{review}");
    assert!(
        issues[0].as_str().unwrap().contains(&format!(
            "through foreign key \"child_follows\" on {schema}.child (ON UPDATE CASCADE)"
        )),
        "{review}"
    );
    drop_schema(&schema, Some(&role));
}

#[test]
#[ignore = "requires the disposable PostgreSQL development fixture as its owner role"]
fn tables_without_large_values_read_past_the_statement_timeout() {
    let (app, window, source, _, schema) = postgres_pair(
        &[
            "CREATE TABLE {s}.numbers (id BIGINT PRIMARY KEY, amount NUMERIC(12,2) NOT NULL, seen TIMESTAMP NOT NULL)",
            // Several megabytes, more than the socket buffers hold while the writer waits.
            "INSERT INTO {s}.numbers SELECT id, id / 100.0, TIMESTAMP '2026-01-01' + id * INTERVAL '1 second' FROM generate_series(1, 300000) AS id",
        ],
        None,
    );
    let endpoint: MovementEndpoint = serde_json::from_value(
        call(&window, "data_movement_endpoints", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .find(|endpoint| endpoint["id"] == source)
            .unwrap()
            .clone(),
    )
    .unwrap();
    let workspace = app
        .state::<Workspaces>()
        .get_for(
            "main",
            uuid::Uuid::parse_str(source["workspaceId"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
    let rows = block_on(async {
        let adapter = workspace
            .workbench
            .movement_postgres(workspace.clone(), endpoint)
            .await
            .unwrap();
        let table = adapter
            .inspect(&DiagramObjectRef::new(&schema, "numbers"))
            .await
            .unwrap()
            .unwrap();
        let spool = MovementSpool::new(tempfile::tempfile().unwrap(), 1 << 20);
        let (sender, mut pages) = mpsc::channel::<Vec<MovementRow>>(1);
        // A writer that takes longer than the 15 s statement timeout while the
        // read is open. One SELECT for the whole table was cancelled here.
        let consume = async {
            let mut rows = 0;
            while let Some(page) = pages.recv().await {
                if rows == 0 {
                    tokio::time::sleep(Duration::from_secs(16)).await;
                }
                rows += page.len();
            }
            rows
        };
        let (read, rows) = tokio::join!(adapter.stream_rows(&table, &spool, sender), consume);
        read.unwrap();
        rows
    });
    assert_eq!(rows, 300000);
    drop_schema(&schema, None);
}

#[test]
#[ignore = "requires the disposable PostgreSQL development fixture as its owner role; run on 16 and on 18"]
fn migration_keeps_unvalidated_not_null_columns_nullable() {
    // PostgreSQL 18 sets attnotnull for NOT VALID NOT NULL although the NULL
    // rows remain. Earlier servers cannot declare that constraint, so there
    // the case checks that a plain nullable column with NULLs migrates as is.
    let (_app, window, source, destination, schema) = postgres_pair(
        &[
            "CREATE SCHEMA {s}_target",
            "CREATE TABLE {s}.partly (id BIGINT PRIMARY KEY, v INTEGER)",
            "INSERT INTO {s}.partly VALUES (1,7),(2,NULL),(3,9)",
            "DO $$BEGIN IF current_setting('server_version_num')::int >= 180000 THEN
               EXECUTE 'ALTER TABLE {s}.partly ADD CONSTRAINT v_present NOT NULL v NOT VALID';
             END IF; END$$",
        ],
        None,
    );
    let (receipt, _) = run_to_boundary(
        &window,
        json!({
            "mode":"migrate","source":source,"destination":destination,
            "sourceObjects":[{"schema":schema,"name":"partly"}],
            "destinationObject":null,"destinationNamespace":format!("{schema}_target"),"mappings":null
        }),
    );
    assert_eq!(receipt["phase"], "verified", "{receipt}");
    assert_eq!(receipt["rowsCommitted"], "3", "{receipt}");
    let mut config = datastratum_postgres::Config::new();
    config
        .host(env::var("PGHOST").unwrap())
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname(env::var("PGDATABASE").unwrap())
        .user(env::var("PGUSER").unwrap())
        .password(env::var("PGPASSWORD").unwrap());
    let observed = block_on(async {
        let mut session = Session::connect_loopback_fixture(config).await.unwrap();
        query(
            &mut session,
            &format!(
                "SELECT (SELECT attnotnull FROM pg_catalog.pg_attribute WHERE attrelid='{schema}_target.partly'::regclass AND attname='v'),
                        (SELECT count(*) FROM {schema}_target.partly WHERE v IS NULL)::text"
            ),
            &[],
            1,
        )
        .await
        .unwrap()
    });
    assert_eq!(
        observed,
        [vec![Value::Bool(false), Value::Text("1".into())]],
        "the migrated column must stay nullable and keep its NULL row"
    );
    drop_schema(&format!("{schema}_target"), None);
    drop_schema(&schema, None);
}
