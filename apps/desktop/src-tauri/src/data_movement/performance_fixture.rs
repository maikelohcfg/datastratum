use super::DataMovement;
use crate::{
    native_entry::EntryChoice,
    profile_commands,
    profiles::{Profiles, id},
    sqlserver::SqlServer,
    workbench_windows::{WorkbenchWindows, authorize},
    workspaces::{Shared, Workspaces, launch_pair, tests::call},
};
use datastratum_core::{ProfileEngine, ProfileFields, ProfileStorage, ProfileTransport};
use datastratum_credentials::SecretValue;
use datastratum_profiles::SelectedCa;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tauri::{
    App, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};

#[derive(Clone, Copy)]
pub(super) enum Stage {
    Capture,
    Write,
    Readback,
}

#[derive(Default)]
pub(super) struct Timings(Mutex<[Duration; 3]>);

pub(super) struct Measurement {
    samples: Arc<Timings>,
    stage: Stage,
    start: Instant,
}

impl Drop for Measurement {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        self.samples.0.lock().unwrap()[self.stage as usize] += elapsed;
    }
}

pub(super) fn measure(samples: &Option<Arc<Timings>>, stage: Stage) -> Option<Measurement> {
    samples.as_ref().map(|samples| Measurement {
        samples: samples.clone(),
        stage,
        start: Instant::now(),
    })
}

struct Configuration {
    engine: ProfileEngine,
    host: String,
    port: u16,
    database: String,
    username: String,
    password: Vec<u8>,
    ca: Option<PathBuf>,
}

impl Configuration {
    fn from_env() -> Self {
        let required = |key| env::var(key).unwrap_or_else(|_| panic!("Missing {key}"));
        match required("DS_MOVEMENT_BENCHMARK_ENGINE").as_str() {
            "postgres" => Self {
                engine: ProfileEngine::Postgresql,
                host: required("PGHOST"),
                port: required("PGPORT").parse().unwrap(),
                database: required("PGDATABASE"),
                username: required("PGUSER"),
                password: required("PGPASSWORD").into_bytes(),
                ca: None,
            },
            "sqlserver" => Self {
                engine: ProfileEngine::Sqlserver,
                host: "localhost".into(),
                port: required("DS_SQLSERVER_FIXTURE_PORT").parse().unwrap(),
                database: "datastratum_driver_fixture".into(),
                username: required("DS_SQLSERVER_FIXTURE_USER"),
                password: fs::read_to_string(required("DS_SQLSERVER_FIXTURE_PASSWORD_FILE"))
                    .unwrap()
                    .trim_end_matches(['\r', '\n'])
                    .as_bytes()
                    .to_vec(),
                ca: Some(PathBuf::from(required("DS_SQLSERVER_FIXTURE_CA_FILE"))),
            },
            engine => panic!("Unknown benchmark engine {engine}"),
        }
    }
}

struct Desktop {
    window: WebviewWindow<MockRuntime>,
    _app: App<MockRuntime>,
    _private: tempfile::TempDir,
    profiles: Profiles,
    source: Value,
    destination: Value,
    samples: Arc<Timings>,
}

impl Desktop {
    fn open(configuration: &Configuration) -> Self {
        let private = tempfile::tempdir().unwrap();
        let profiles = Profiles::new(private.path().to_owned());
        let samples = Arc::new(Timings::default());
        let mut movement = DataMovement::open(private.path());
        movement.fixture_timings = Some(samples.clone());
        let shared = Shared::default();
        let first = launch_pair(&shared, None, None);
        let workspaces = Workspaces::new(shared, first);
        let source_key = workspaces.entries_for("main").remove(0).key().to_string();
        let destination_key = workspaces.open_for("main").unwrap().key().to_string();
        let app = mock_builder()
            .manage(profiles.clone())
            .manage(workspaces)
            .manage(WorkbenchWindows::default())
            .manage(SqlServer::new(false))
            .manage(movement)
            .invoke_handler(authorize(tauri::generate_handler![
                profile_commands::profile_open,
                profile_commands::profile_save,
                profile_commands::profile_connect,
                super::data_movement_endpoints,
                super::data_movement_review,
                super::data_movement_start,
                super::data_movement_status,
            ]))
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        crate::workbench_windows::page_loaded(app.handle(), "main");
        let mut desktop = Self {
            window,
            _app: app,
            _private: private,
            profiles,
            source: Value::Null,
            destination: Value::Null,
            samples,
        };
        desktop.source = desktop.connect(&source_key, "Benchmark source", configuration);
        desktop.destination =
            desktop.connect(&destination_key, "Benchmark destination", configuration);
        let endpoints = desktop.invoke(None, "data_movement_endpoints", json!({}));
        let endpoints = endpoints.as_array().unwrap();
        for id in [&desktop.source, &desktop.destination] {
            assert!(endpoints.iter().any(|entry| &entry["id"] == id));
        }
        desktop
    }

    fn invoke(&self, key: Option<&str>, command: &str, args: Value) -> Value {
        call(&self.window, key, command, args).unwrap_or_else(|error| panic!("{command}: {error}"))
    }

    fn connect(&self, key: &str, name: &str, config: &Configuration) -> Value {
        let opened = self.invoke(Some(key), "profile_open", json!({"engine": config.engine}));
        let draft_id = id(opened["draftId"].as_str().unwrap()).unwrap();
        let mut fields: ProfileFields = serde_json::from_value(opened["fields"].clone()).unwrap();
        fields.name = name.into();
        fields.host.clone_from(&config.host);
        fields.port = config.port;
        fields.database.clone_from(&config.database);
        fields.username.clone_from(&config.username);
        fields.storage = ProfileStorage::Session;
        let ca = config.ca.clone();
        fields.transport = Some(if ca.is_some() {
            ProfileTransport::VerifiedTls
        } else {
            ProfileTransport::Plain
        });
        let secret = SecretValue::new(config.password.clone());
        let entered = block_on(self.profiles.run(move |registry| {
            if let Some(ca) = ca {
                fields = registry
                    .select_ca(draft_id, fields, SelectedCa::read(&ca).unwrap())?
                    .fields;
            }
            registry.accept_entry(
                draft_id,
                fields,
                Some(EntryChoice {
                    secret,
                    storage: ProfileStorage::Session,
                }),
            )
        }))
        .unwrap();
        let args = json!({"draftId":entered.draft_id,"fields":entered.fields});
        self.invoke(Some(key), "profile_save", args.clone());
        let connected = self.invoke(Some(key), "profile_connect", args);
        assert_eq!(connected["target"]["database"], config.database);
        json!({"workspaceId":key,"sessionId":connected["target"]["sessionId"]})
    }

    fn request(&self, table_count: u64, source_schema: &str, destination_schema: &str) -> Value {
        let tables: Vec<_> = (1..=table_count)
            .map(|table| {
                let name = format!("scale_{table:02}");
                json!({
                    "source":{"schema":source_schema,"name":name},
                    "destination":{"schema":destination_schema,"name":name},
                    "action":"copy","writeMode":"insert_missing","matchColumns":["id"],
                })
            })
            .collect();
        json!({"request":{
            "mode":"copy","source":self.source,"destination":self.destination,
            "sourceObjects":[],"tables":tables,
        }})
    }
}

#[test]
#[ignore = "requires a seeded disposable PostgreSQL or SQL Server fixture"]
fn reviewed_64_table_insert_missing() {
    let config = Configuration::from_env();
    let source = env::var("DS_MOVEMENT_BENCHMARK_SOURCE").unwrap();
    let destination = env::var("DS_MOVEMENT_BENCHMARK_DESTINATION").unwrap();
    let case = env::var("DS_MOVEMENT_BENCHMARK_CASE").unwrap();
    assert!(matches!(case.as_str(), "initial" | "repeat"));
    let repeat = case == "repeat";
    let desktop = Desktop::open(&config);
    if !repeat {
        let over_limit = call(
            &desktop.window,
            None,
            "data_movement_review",
            desktop.request(65, &source, &destination),
        )
        .expect_err("65 selected tables should be rejected");
        assert!(over_limit.as_str().unwrap().contains("bounded batch"));
    }

    let review_started = Instant::now();
    let review = desktop.invoke(
        None,
        "data_movement_review",
        desktop.request(64, &source, &destination),
    );
    let review_elapsed = review_started.elapsed();
    assert_eq!(review["issues"], json!([]), "{review}");
    let tables = review["tables"].as_array().unwrap();
    assert_eq!(tables.len(), 64);
    for table in tables {
        assert_eq!(table["issues"], json!([]), "{table}");
    }
    let args = json!({"reviewId":review["id"]});
    let run_started = Instant::now();
    let mut last_progress = run_started;
    assert_eq!(
        desktop.invoke(None, "data_movement_start", args.clone())["phase"],
        "running"
    );
    let receipt = loop {
        let status = desktop.invoke(None, "data_movement_status", args.clone());
        if status["phase"] != "running" {
            break status;
        }
        assert!(run_started.elapsed() < Duration::from_secs(900), "{status}");
        if last_progress.elapsed() >= Duration::from_secs(15) {
            println!(
                "Running for {:.1}s with {} committed rows. {}",
                run_started.elapsed().as_secs_f64(),
                status["rowsCommitted"],
                status["message"],
            );
            last_progress = Instant::now();
        }
        thread::sleep(Duration::from_millis(25));
    };
    let run_elapsed = run_started.elapsed();
    assert_eq!(receipt["phase"], "verified", "{receipt}");
    let committed = if repeat { "1" } else { "16447" };
    assert_eq!(receipt["rowsCommitted"], committed);
    assert_eq!(receipt["rowsVerified"], committed);
    let tables = receipt["tables"].as_array().unwrap();
    assert_eq!(tables.len(), 64);
    for (index, table) in tables.iter().enumerate() {
        let original_rows = if index == 0 { 16384 } else { 1 };
        let inserted = if repeat {
            u64::from(index == 0)
        } else {
            original_rows
        };
        let skipped = if repeat { original_rows } else { 0 };
        assert_eq!(table["source"]["name"], format!("scale_{:02}", index + 1));
        assert_eq!(table["phase"], "verified", "{table}");
        assert_eq!(table["rowsInserted"], inserted.to_string(), "{table}");
        assert_eq!(table["rowsUpdated"], "0", "{table}");
        assert_eq!(table["rowsSkipped"], skipped.to_string(), "{table}");
        assert_eq!(table["rowsVerified"], inserted.to_string(), "{table}");
    }
    let [capture, write, readback] = *desktop.samples.0.lock().unwrap();
    assert!(
        [capture, write, readback]
            .iter()
            .all(|elapsed| !elapsed.is_zero())
    );
    let other = run_elapsed.saturating_sub(capture + write + readback);
    println!(
        "{}",
        json!({
            "case": case,
            "review_seconds": review_elapsed.as_secs_f64(),
            "approval_to_receipt_seconds": run_elapsed.as_secs_f64(),
            "source_capture_and_preflight_seconds": capture.as_secs_f64(),
            "native_destination_write_seconds": write.as_secs_f64(),
            "native_fresh_session_readback_seconds": readback.as_secs_f64(),
            "dispatch_and_other_seconds": other.as_secs_f64(),
            "rows_committed": committed,
        })
    );
}
