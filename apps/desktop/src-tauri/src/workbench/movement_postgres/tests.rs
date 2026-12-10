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
