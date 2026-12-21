//! Every test sends only to a stand-in server on loopback, never to PostHog.

use super::*;
use datastratum_core::{
    UsageAssistant, UsageAssistantPaired, UsageConnectionOpened, UsageDurationRange,
    UsageErrorShown, UsageOperationFinished, UsageOperationKind, UsageOutcome, UsageRowRange,
    UsageSqlstateClass,
};
use serde_json::json;
use std::net::SocketAddr;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use uuid::Uuid;

const KEY: &str = "phc_test_key_for_loopback";

/// What the stand-in does with each connection.
#[derive(Clone, Copy)]
enum Server {
    /// Reads the request and answers 200.
    Accept,
    /// Accepts the connection and never answers.
    Silent,
    /// Answers 503.
    Busy,
}

struct StandIn {
    address: SocketAddr,
    /// The body of each request received, and the count of connections.
    bodies: mpsc::UnboundedReceiver<serde_json::Value>,
    connections: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

async fn stand_in(mode: Server) -> StandIn {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (tx, bodies) = mpsc::unbounded_channel();
    let connections = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = connections.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let tx = tx.clone();
            tokio::spawn(async move {
                if matches!(mode, Server::Silent) {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                    return;
                }
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head, body) = loop {
                    let Ok(read) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&buffer).to_string();
                    let Some(end) = text.find("\r\n\r\n") else {
                        continue;
                    };
                    let head = text[..end].to_ascii_lowercase();
                    let length: usize = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap();
                    if buffer.len() >= end + 4 + length {
                        break (head, buffer[end + 4..end + 4 + length].to_vec());
                    }
                };
                // The request line and header names go with the body, for the test to check.
                let mut received: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let mut names: Vec<&str> = head
                    .lines()
                    .skip(1)
                    .filter_map(|line| line.split_once(':').map(|(name, _)| name))
                    .collect();
                names.sort_unstable();
                received["__request"] = json!(head.lines().next().unwrap_or_default());
                received["__headers"] = json!(names);
                let _ = tx.send(received);
                let answer: &[u8] = match mode {
                    Server::Accept => {
                        b"HTTP/1.1 200 OK\r\ncontent-length: 15\r\n\r\n{\"status\":\"Ok\"}"
                    }
                    _ => b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n",
                };
                let _ = socket.write_all(answer).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    StandIn {
        address,
        bodies,
        connections,
    }
}

fn usage(
    directory: &Path,
    key: Option<&'static str>,
    address: SocketAddr,
    decision: Option<bool>,
) -> UsageStatistics {
    let usage = UsageStatistics::new(directory, key, Endpoint::Loopback(address));
    if let Some(share) = decision {
        usage.decide(share, "main").unwrap();
    }
    usage
}

fn connection(engine: UsageEngine) -> UsageEvent {
    UsageEvent::ConnectionOpened(UsageConnectionOpened {
        engine,
        server_major_version: Some(16),
    })
}

fn operation() -> UsageEvent {
    UsageEvent::OperationFinished(UsageOperationFinished {
        kind: UsageOperationKind::Import,
        engine: UsageEngine::Postgresql,
        outcome: UsageOutcome::Completed,
        rows: UsageRowRange::of(Some(2_500)),
        duration: UsageDurationRange::of(Duration::from_millis(3_200)),
    })
}

fn connections(stand_in: &StandIn) -> usize {
    stand_in
        .connections
        .load(std::sync::atomic::Ordering::SeqCst)
}

#[tokio::test]
async fn nothing_is_queued_or_connected_while_undecided_or_off() {
    let server = stand_in(Server::Accept).await;
    for decision in [None, Some(false)] {
        let directory = tempfile::tempdir().unwrap();
        let usage = usage(directory.path(), Some(KEY), server.address, decision);
        usage.record(connection(UsageEngine::Postgresql));
        usage.record(operation());
        assert_eq!(usage.lock().queue.len(), 0);
        assert!(usage.take().is_none());
        usage.flush().await;
        usage.flush_at_exit(EXIT_WAIT).await;
        assert_eq!(usage.sent().waiting, 0);
    }
    assert_eq!(connections(&server), 0);
}

#[tokio::test]
async fn a_build_without_a_key_never_asks_stores_or_connects() {
    let server = stand_in(Server::Accept).await;
    let directory = tempfile::tempdir().unwrap();
    let usage = usage(directory.path(), None, server.address, None);
    assert_eq!(
        usage.view("main"),
        UsageStatisticsView {
            available: false,
            decision: UsageDecision::Off,
            ask: false,
            installation_id: None,
        }
    );
    assert!(usage.decide(true, "main").is_err());
    assert!(usage.reset("main").is_err());
    usage.record(connection(UsageEngine::Postgresql));
    assert!(usage.take().is_none());
    tokio::time::timeout(Duration::from_millis(200), usage.run())
        .await
        .expect("an inert sender returns at once");
    usage.flush_at_exit(EXIT_WAIT).await;
    assert_eq!(connections(&server), 0);
    assert!(!stored::path(directory.path()).exists());
    // The release-only key is absent from every test and debug build.
    assert_eq!(super::KEY, None);
}

#[test]
fn the_first_launch_question_goes_to_one_window_once() {
    let directory = tempfile::tempdir().unwrap();
    let address = "127.0.0.1:9".parse().unwrap();
    let usage = usage(directory.path(), Some(KEY), address, None);
    assert!(usage.view("main").ask);
    assert!(!usage.view("workbench-1").ask);
    // The same window, after a reload, asks again; nothing was decided.
    assert!(usage.view("main").ask);
    assert_eq!(usage.view("main").decision, UsageDecision::Undecided);
    let decided = usage.decide(false, "main").unwrap();
    assert!(!decided.ask);
    assert_eq!(decided.decision, UsageDecision::Off);
    // The next launch reads the decision and does not ask.
    let next = UsageStatistics::new(directory.path(), Some(KEY), Endpoint::Loopback(address));
    assert!(!next.view("main").ask);
    assert_eq!(next.view("main").decision, UsageDecision::Off);
}

#[test]
fn an_undecided_launch_asks_again_at_the_next_launch() {
    let directory = tempfile::tempdir().unwrap();
    let address = "127.0.0.1:9".parse().unwrap();
    let first = usage(directory.path(), Some(KEY), address, None);
    assert!(first.view("main").ask);
    let next = usage(directory.path(), Some(KEY), address, None);
    assert!(next.view("main").ask);
}

/// The exact JSON PostHog receives for each event, with a fixed id.
#[test]
fn each_event_sends_exactly_its_pinned_json() {
    let id = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    let events = [
        UsageEvent::AppStarted(UsageAppStarted {
            app_version: UsageAppVersion::parse("0.1.0-preview.2").unwrap(),
            os: UsageOs::Macos,
            os_major_version: Some(15),
            arch: UsageArch::Aarch64,
        }),
        connection(UsageEngine::Mariadb),
        UsageEvent::FeatureOpened(UsageFeatureOpened {
            feature: UsageFeature::SchemaComparison,
            engine: UsageEngine::Postgresql,
        }),
        operation(),
        UsageEvent::ErrorShown(UsageErrorShown {
            engine: UsageEngine::Postgresql,
            sqlstate_class: UsageSqlstateClass::of("42P01"),
        }),
        UsageEvent::AssistantPaired(UsageAssistantPaired {
            assistant: UsageAssistant::ClaudeCode,
        }),
    ];
    let flags = |properties: serde_json::Value| {
        let mut properties = properties;
        properties["$process_person_profile"] = json!(false);
        properties
    };
    let id_text = "01234567-89ab-cdef-0123-456789abcdef";
    let expected = json!({
        "api_key": KEY,
        "batch": [
            {"event": "app_started", "distinct_id": id_text, "properties": flags(json!({
                "app_version": "0.1.0", "os": "macos", "os_major_version": 15, "arch": "aarch64"}))},
            {"event": "connection_opened", "distinct_id": id_text, "properties": flags(json!({
                "engine": "mariadb", "server_major_version": 16}))},
            {"event": "feature_opened", "distinct_id": id_text, "properties": flags(json!({
                "feature": "schema_comparison", "engine": "postgresql"}))},
            {"event": "operation_finished", "distinct_id": id_text, "properties": flags(json!({
                "kind": "import", "engine": "postgresql", "outcome": "completed",
                "rows": "1_to_10k", "duration": "1s_to_10s"}))},
            {"event": "error_shown", "distinct_id": id_text, "properties": flags(json!({
                "engine": "postgresql", "sqlstate_class": "42"}))},
            {"event": "assistant_paired", "distinct_id": id_text, "properties": flags(json!({
                "assistant": "claude_code"}))},
        ]
    });
    let body = send::body(KEY, id, &events);
    assert_eq!(body, expected);
    // Nothing else: no `$set`, timestamp, IP or person fields anywhere.
    for event in body["batch"].as_array().unwrap() {
        let mut keys: Vec<_> = event.as_object().unwrap().keys().collect();
        keys.sort_unstable();
        assert_eq!(keys, ["distinct_id", "event", "properties"]);
        for key in event["properties"].as_object().unwrap().keys() {
            assert!(
                !key.starts_with('$') || key == "$process_person_profile",
                "{key}"
            );
        }
    }
}

/// The PostHog flags, each one named constant: no person profile, and no `$geoip_disable`,
/// so PostHog keeps the country it works out from the request (the owner's choice). A
/// change to either is a one-line, visible diff here.
#[test]
fn the_posthog_flags_are_pinned() {
    const { assert!(!send::PROCESS_PERSON_PROFILE) };
    assert_eq!(send::GEOIP_DISABLE, None);
    let body = send::body(KEY, Uuid::from_u128(1), &[connection(UsageEngine::Redis)]);
    let properties = body["batch"][0]["properties"].as_object().unwrap();
    assert_eq!(properties["$process_person_profile"], json!(false));
    assert!(!properties.contains_key("$geoip_disable"), "{properties:?}");
}

/// Every event of every kind, for checks that cover all of them.
fn every_event() -> Vec<UsageEvent> {
    vec![
        app_started(),
        connection(UsageEngine::Postgresql),
        UsageEvent::FeatureOpened(UsageFeatureOpened {
            feature: UsageFeature::TableData,
            engine: UsageEngine::Duckdb,
        }),
        operation(),
        UsageEvent::ErrorShown(UsageErrorShown {
            engine: UsageEngine::Postgresql,
            sqlstate_class: UsageSqlstateClass::of("23505"),
        }),
        UsageEvent::AssistantPaired(UsageAssistantPaired {
            assistant: UsageAssistant::Other,
        }),
    ]
}

/// The installation ID appears in a request only as each event's `distinct_id`: in no
/// property, in no other field, and in none of its other spellings.
#[test]
fn the_installation_id_appears_in_the_body_only_as_distinct_id() {
    let id = Uuid::new_v4();
    let events = every_event();
    let mut body = send::body(KEY, id, &events);
    let spellings = [
        id.hyphenated().to_string(),
        id.simple().to_string(),
        id.hyphenated().to_string().to_uppercase(),
        id.simple().to_string().to_uppercase(),
    ];
    let text = body.to_string();
    assert_eq!(text.matches(spellings[0].as_str()).count(), events.len());
    for event in body["batch"].as_array_mut().unwrap() {
        assert_eq!(event["distinct_id"], json!(spellings[0]));
        event.as_object_mut().unwrap().remove("distinct_id");
    }
    let rest = body.to_string();
    for spelling in &spellings {
        assert!(!rest.contains(spelling.as_str()), "{spelling} in {rest}");
    }
}

#[tokio::test]
async fn a_batch_reaches_the_stand_in_and_is_listed_as_sent() {
    let mut server = stand_in(Server::Accept).await;
    let directory = tempfile::tempdir().unwrap();
    let usage = usage(directory.path(), Some(KEY), server.address, Some(true));
    usage.record(connection(UsageEngine::Sqlite));
    usage.flush().await;
    let body = server.bodies.recv().await.unwrap();
    assert_eq!(body["__request"], "post /batch/ http/1.1");
    // Only these headers: no user agent or anything else about this computer.
    assert_eq!(
        body["__headers"],
        json!(["connection", "content-length", "content-type", "host"])
    );
    assert_eq!(body["api_key"], KEY);
    let names: Vec<_> = body["batch"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["event"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["app_started", "connection_opened"]);
    let distinct = body["batch"][0]["distinct_id"].as_str().unwrap();
    assert!(
        body["batch"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["distinct_id"] == distinct)
    );
    let listed = usage.sent();
    assert_eq!(listed.sent.len(), 2);
    assert_eq!(listed.waiting, 0);
    // The installation ID is the one in the state file and in the Privacy dialog, and the
    // list of sent events does not carry it.
    assert_eq!(id_in_file(directory.path()).as_deref(), Some(distinct));
    assert_eq!(
        usage.view("main").installation_id.as_deref(),
        Some(distinct)
    );
    assert!(!serde_json::to_string(&listed).unwrap().contains(distinct));
}

/// The state file's ID, read as written.
fn id_in_file(directory: &Path) -> Option<String> {
    let bytes = std::fs::read(stored::path(directory)).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["id"].as_str().map(str::to_owned)
}

/// The ID through the host: absent while undecided and off and without a key, made on On,
/// deleted on Off, replaced on reset, and never the same after Off and On.
#[tokio::test]
async fn the_installation_id_follows_the_decision() {
    let server = stand_in(Server::Accept).await;
    let directory = tempfile::tempdir().unwrap();
    let usage = usage(directory.path(), Some(KEY), server.address, None);
    assert_eq!(id_in_file(directory.path()), None);
    assert_eq!(usage.view("main").installation_id, None);
    assert!(usage.reset("main").unwrap().installation_id.is_none());
    usage.decide(false, "main").unwrap();
    assert_eq!(id_in_file(directory.path()), None);
    assert_eq!(usage.view("main").installation_id, None);

    let on = usage.decide(true, "main").unwrap().installation_id.unwrap();
    assert_eq!(id_in_file(directory.path()).as_ref(), Some(&on));
    assert_eq!(Uuid::parse_str(&on).unwrap().get_version_num(), 4);
    let reset = usage.reset("main").unwrap().installation_id.unwrap();
    assert_ne!(reset, on);
    assert_eq!(id_in_file(directory.path()).as_ref(), Some(&reset));
    // The next launch reads the same ID.
    let next = UsageStatistics::new(
        directory.path(),
        Some(KEY),
        Endpoint::Loopback(server.address),
    );
    assert_eq!(next.view("main").installation_id.as_ref(), Some(&reset));

    let off = usage.decide(false, "main").unwrap();
    assert_eq!(off.installation_id, None);
    assert_eq!(id_in_file(directory.path()), None);
    let again = usage.decide(true, "main").unwrap().installation_id.unwrap();
    assert!(again != on && again != reset);
    assert_eq!(connections(&server), 0, "nothing here runs the sender");
}

/// Reset sends nothing queued under the old ID with the new one, drops a request in
/// flight, and the next batch is under the new ID alone, with its own launch event.
#[tokio::test]
async fn a_reset_never_mixes_two_ids_in_one_batch() {
    let silent = stand_in(Server::Silent).await;
    let directory = tempfile::tempdir().unwrap();
    let usage = std::sync::Arc::new(usage(
        directory.path(),
        Some(KEY),
        silent.address,
        Some(true),
    ));
    usage.record(operation());
    let flushing = tokio::spawn({
        let usage = usage.clone();
        async move { usage.flush().await }
    });
    while connections(&silent) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    usage.record(connection(UsageEngine::Mysql));
    usage.reset("main").unwrap();
    tokio::time::timeout(Duration::from_secs(1), flushing)
        .await
        .expect("reset ends the request in flight")
        .unwrap();
    let queued = usage.lock().queue.clone();
    let names: Vec<_> = queued.iter().map(UsageEvent::name).collect();
    assert_eq!(names, ["app_started"], "the old ID's events were discarded");
    let (body, _) = usage.take().unwrap();
    let new_id = usage.view("main").installation_id.unwrap();
    for event in body["batch"].as_array().unwrap() {
        assert_eq!(event["distinct_id"], json!(new_id));
    }
    // The same connection counts again under the new ID.
    usage.record(connection(UsageEngine::Mysql));
    assert_eq!(usage.lock().queue.len(), 1);
}

#[test]
fn connections_features_and_errors_count_once_per_launch() {
    let directory = tempfile::tempdir().unwrap();
    let address = "127.0.0.1:9".parse().unwrap();
    let usage = usage(directory.path(), Some(KEY), address, Some(true));
    let base = usage.lock().queue.len();
    assert_eq!(base, 1, "app_started");
    usage.record(connection(UsageEngine::Postgresql));
    usage.record(connection(UsageEngine::Postgresql));
    usage.record(connection(UsageEngine::Mysql));
    let feature =
        |feature, engine| UsageEvent::FeatureOpened(UsageFeatureOpened { feature, engine });
    usage.record(feature(UsageFeature::SqlEditor, UsageEngine::Postgresql));
    usage.record(feature(UsageFeature::SqlEditor, UsageEngine::Postgresql));
    usage.record(feature(UsageFeature::SqlEditor, UsageEngine::Mysql));
    usage.record(feature(UsageFeature::Export, UsageEngine::Postgresql));
    let error = |code| {
        UsageEvent::ErrorShown(UsageErrorShown {
            engine: UsageEngine::Postgresql,
            sqlstate_class: UsageSqlstateClass::of(code),
        })
    };
    usage.record(error("42P01"));
    usage.record(error("42703"));
    usage.record(error("23505"));
    // Operations are counted each time.
    usage.record(operation());
    usage.record(operation());
    assert_eq!(usage.lock().queue.len() - base, 2 + 3 + 2 + 2);
}

#[test]
fn the_queue_stops_at_its_cap() {
    let directory = tempfile::tempdir().unwrap();
    let address = "127.0.0.1:9".parse().unwrap();
    let usage = usage(directory.path(), Some(KEY), address, Some(true));
    for _ in 0..QUEUE_CAP * 3 {
        usage.record(operation());
    }
    assert_eq!(usage.lock().queue.len(), QUEUE_CAP);
    assert_eq!(usize::from(usage.sent().waiting), QUEUE_CAP);
}

#[tokio::test]
async fn turning_off_discards_the_queue_and_drops_a_request_in_flight() {
    let server = stand_in(Server::Silent).await;
    let directory = tempfile::tempdir().unwrap();
    let usage = std::sync::Arc::new(usage(
        directory.path(),
        Some(KEY),
        server.address,
        Some(true),
    ));
    usage.record(operation());
    let flushing = tokio::spawn({
        let usage = usage.clone();
        async move { usage.flush().await }
    });
    while connections(&server) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    usage.record(operation());
    assert!(!usage.lock().queue.is_empty());
    let started = Instant::now();
    usage.decide(false, "main").unwrap();
    assert!(usage.lock().queue.is_empty());
    tokio::time::timeout(Duration::from_secs(1), flushing)
        .await
        .expect("off ends the request in flight")
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(usage.sent().sent.is_empty());
    usage.record(operation());
    assert!(usage.lock().queue.is_empty());
}

#[tokio::test]
async fn a_silent_server_does_not_hold_an_exit_past_its_bound() {
    let server = stand_in(Server::Silent).await;
    let directory = tempfile::tempdir().unwrap();
    let usage = usage(directory.path(), Some(KEY), server.address, Some(true));
    usage.record(operation());
    let started = Instant::now();
    usage.flush_at_exit(EXIT_WAIT).await;
    let waited = started.elapsed();
    assert!(
        waited >= EXIT_WAIT && waited < EXIT_WAIT + Duration::from_millis(500),
        "{waited:?}"
    );
    assert_eq!(connections(&server), 1);
    // Dropped silently: nothing is listed as sent and nothing waits.
    assert!(usage.sent().sent.is_empty());
    assert_eq!(usage.sent().waiting, 0);
}

/// Tauri's event loop calls the exit wait on its own thread, outside any runtime context.
#[test]
fn the_exit_wait_runs_outside_a_runtime_within_what_is_left() {
    let wait = |flush: tauri::async_runtime::JoinHandle<()>, left: Duration| {
        let now = Instant::now();
        let started = now.checked_sub(EXIT_WAIT - left).unwrap();
        std::thread::spawn(move || exit_finished(Some((started, flush))))
            .join()
            .expect("the exit wait panicked");
        now.elapsed()
    };
    // A last batch that never ends is waited for only for what is left of EXIT_WAIT.
    let left = Duration::from_millis(200);
    let waited = wait(tauri::async_runtime::spawn(std::future::pending()), left);
    assert!(waited >= left && waited < EXIT_WAIT, "{waited:?}");
    // One that has ended does not hold the exit.
    let waited = wait(tauri::async_runtime::spawn(async {}), EXIT_WAIT);
    assert!(waited < Duration::from_millis(500), "{waited:?}");
}

#[tokio::test]
async fn a_refusing_or_busy_server_is_dropped_without_an_error() {
    // Nothing listens on a port that was just released.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let directory = tempfile::tempdir().unwrap();
    let refused = usage(directory.path(), Some(KEY), closed, Some(true));
    let started = Instant::now();
    refused.flush_at_exit(EXIT_WAIT).await;
    assert!(started.elapsed() < EXIT_WAIT);
    assert!(refused.sent().sent.is_empty());

    let mut busy = stand_in(Server::Busy).await;
    let directory = tempfile::tempdir().unwrap();
    let usage = usage(directory.path(), Some(KEY), busy.address, Some(true));
    usage.flush_at_exit(EXIT_WAIT).await;
    assert!(busy.bodies.recv().await.is_some());
    assert!(usage.sent().sent.is_empty());
    assert_eq!(usage.sent().waiting, 0);
}

#[tokio::test]
async fn a_busy_server_gets_three_attempts_then_the_batch_is_dropped() {
    let mut busy = stand_in(Server::Busy).await;
    let directory = tempfile::tempdir().unwrap();
    let usage = usage(directory.path(), Some(KEY), busy.address, Some(true));
    usage.flush().await;
    for _ in 0..ATTEMPTS {
        assert!(busy.bodies.recv().await.is_some());
    }
    assert!(busy.bodies.try_recv().is_err());
    assert!(usage.sent().sent.is_empty());
    assert_eq!(usage.sent().waiting, 0);
}

#[test]
fn versions_and_keys_are_read_strictly() {
    assert_eq!(major(b"15.2"), Some(15));
    assert_eq!(major(b"6.8.0-49-generic"), Some(6));
    assert_eq!(major(b"1000.1"), None);
    assert_eq!(major(b"x"), None);
    assert!(valid_key("phc_AbC123"));
    assert!(!valid_key("short"));
    assert!(!valid_key("phc key with spaces"));
}

/// A sender started on Tauri's runtime, as the desktop starts it, with sharing on and
/// sending to a stand-in. The exit tests use it to show that a held exit leaves it working.
pub(crate) struct Running {
    usage: &'static UsageStatistics,
    stand_in: StandIn,
    _directory: tempfile::TempDir,
}

impl Running {
    pub(crate) fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let stand_in = tauri::async_runtime::block_on(stand_in(Server::Accept));
        let usage: &'static UsageStatistics = Box::leak(Box::new(usage(
            directory.path(),
            Some(KEY),
            stand_in.address,
            Some(true),
        )));
        tauri::async_runtime::spawn(usage.run());
        Self {
            usage,
            stand_in,
            _directory: directory,
        }
    }

    /// Events queued and not yet sent.
    pub(crate) fn waiting(&self) -> u16 {
        self.usage.sent().waiting
    }

    /// Connections the stand-in has accepted.
    pub(crate) fn connections(&self) -> usize {
        self.stand_in
            .connections
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Queues a connection event without waking the sender.
    pub(crate) fn record(&self) {
        self.usage.record(connection(UsageEngine::Postgresql));
    }

    /// Wakes the sender as a full queue would.
    pub(crate) fn wake(&self) {
        self.usage.wake.notify_one();
    }

    /// The names of the events in the next batch the stand-in receives.
    pub(crate) fn received(&mut self) -> Vec<String> {
        let bodies = &mut self.stand_in.bodies;
        let body = tauri::async_runtime::block_on(async move {
            tokio::time::timeout(Duration::from_secs(5), bodies.recv()).await
        })
        .expect("the sender sent nothing within 5 seconds")
        .unwrap();
        let mut names: Vec<String> = body["batch"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["event"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }
}

/// The last batch starts only at Tauri's real exit, never at an exit request that the close
/// and quit questions may still hold or refuse, and the exit code never reaches the sender.
#[test]
fn only_the_real_exit_starts_the_last_batch() {
    let main = include_str!("../main.rs");
    assert_eq!(main.matches("usage_statistics::exit_started(").count(), 1);
    assert_eq!(main.matches("usage_statistics::exit_finished(").count(), 1);
    let arm = main
        .find("if let tauri::RunEvent::Exit = event {")
        .expect("the RunEvent::Exit arm");
    let end = arm
        + main[arm..]
            .find("\n            }\n")
            .expect("the arm's end");
    for call in [
        "usage_statistics::exit_started(",
        "usage_statistics::exit_finished(",
    ] {
        let at = main.find(call).unwrap();
        assert!(
            arm < at && at < end,
            "{call} is outside the RunEvent::Exit arm"
        );
    }
    for (name, source) in [
        (
            "workbench_windows.rs",
            include_str!("../workbench_windows.rs"),
        ),
        (
            "exit_question.rs",
            include_str!("../workbench_windows/exit_question.rs"),
        ),
        (
            "schedule_exit.rs",
            include_str!("../workbench_windows/schedule_exit.rs"),
        ),
        (
            "changes.rs",
            include_str!("../workbench_windows/changes.rs"),
        ),
    ] {
        assert!(
            !source.contains("usage_statistics"),
            "{name} reaches the usage statistics sender"
        );
    }
}

/// Makes saving, and optionally removing, the state file fail on this thread until dropped.
struct Failing;

impl Failing {
    fn saves(removes: bool) -> Self {
        stored::FAIL_SAVES.with(|fail| fail.set(true));
        stored::FAIL_REMOVES.with(|fail| fail.set(removes));
        Failing
    }
}

impl Drop for Failing {
    fn drop(&mut self) {
        stored::FAIL_SAVES.with(|fail| fail.set(false));
        stored::FAIL_REMOVES.with(|fail| fail.set(false));
    }
}

/// What the next launch would do with the state folder as it is now.
fn next_launch(directory: &Path) -> UsageStatisticsView {
    let address = "127.0.0.1:9".parse().unwrap();
    UsageStatistics::new(directory, Some(KEY), Endpoint::Loopback(address)).view("main")
}

/// Off or a reset that cannot be saved must not leave the file saying On with the old ID:
/// the file is removed, so the next launch asks again and sends nothing.
#[test]
fn a_failed_save_of_off_or_reset_removes_the_file() {
    for reset in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let usage = usage(
            directory.path(),
            Some(KEY),
            "127.0.0.1:9".parse().unwrap(),
            Some(true),
        );
        let old = id_in_file(directory.path()).unwrap();
        let failing = Failing::saves(false);
        let error = if reset {
            usage.reset("main")
        } else {
            usage.decide(false, "main")
        }
        .unwrap_err();
        drop(failing);
        if reset {
            assert_eq!(
                error,
                "DataStratum could not save the new installation ID, so it removed its usage statistics file. The new ID is used until DataStratum quits, and DataStratum asks again at the next launch."
            );
            let now = usage.view("main").installation_id.unwrap();
            assert_ne!(now, old);
        } else {
            assert_eq!(
                error,
                "DataStratum could not save this choice, so it removed its usage statistics file. Nothing is sent, and DataStratum asks again at the next launch."
            );
            assert_eq!(usage.view("main").decision, UsageDecision::Off);
            usage.record(operation());
            assert!(usage.take().is_none());
        }
        assert!(!stored::path(directory.path()).exists(), "reset: {reset}");
        let next = next_launch(directory.path());
        assert_eq!(next.decision, UsageDecision::Undecided);
        assert!(next.ask);
        assert_eq!(next.installation_id, None);
    }
}

/// When the file can be neither saved nor removed, the dialog says plainly that the old
/// state returns at the next launch.
#[test]
fn a_failed_save_and_removal_says_the_old_state_returns() {
    for reset in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let usage = usage(
            directory.path(),
            Some(KEY),
            "127.0.0.1:9".parse().unwrap(),
            Some(true),
        );
        let old = id_in_file(directory.path()).unwrap();
        let failing = Failing::saves(true);
        let error = if reset {
            usage.reset("main")
        } else {
            usage.decide(false, "main")
        }
        .unwrap_err();
        drop(failing);
        assert_eq!(
            error,
            if reset {
                "The new installation ID could not be saved. DataStratum will send under the old ID again the next time it starts unless you reset it again."
            } else {
                "Your choice to turn sharing off could not be saved. DataStratum will share again the next time it starts unless you turn it off again."
            }
        );
        // That is exactly what the next launch does.
        assert_eq!(id_in_file(directory.path()).as_deref(), Some(old.as_str()));
        let next = next_launch(directory.path());
        assert_eq!(next.decision, UsageDecision::On);
        assert_eq!(next.installation_id.as_deref(), Some(old.as_str()));
    }
}

/// A page cannot flood the project with new installations: one launch makes at most five
/// IDs, whether by Reset ID or by turning sharing on again. Off is never refused.
#[test]
fn one_launch_makes_at_most_five_installation_ids() {
    let directory = tempfile::tempdir().unwrap();
    let usage = usage(
        directory.path(),
        Some(KEY),
        "127.0.0.1:9".parse().unwrap(),
        Some(true),
    );
    for _ in 0..4 {
        usage.reset("main").unwrap();
    }
    let fifth = id_in_file(directory.path()).unwrap();
    let refused = "DataStratum has already made five installation IDs in this launch. Restart DataStratum to make another.";
    assert_eq!(usage.reset("main").unwrap_err(), refused);
    assert_eq!(
        id_in_file(directory.path()).as_deref(),
        Some(fifth.as_str())
    );
    assert_eq!(
        usage.view("main").installation_id.as_deref(),
        Some(fifth.as_str())
    );
    // Off still works; turning sharing on again would make a sixth ID.
    usage.decide(false, "main").unwrap();
    assert_eq!(usage.decide(true, "main").unwrap_err(), refused);
    assert_eq!(usage.view("main").decision, UsageDecision::Off);
    assert_eq!(id_in_file(directory.path()), None);
    // A new launch may make IDs again.
    let next = UsageStatistics::new(
        directory.path(),
        Some(KEY),
        Endpoint::Loopback("127.0.0.1:9".parse().unwrap()),
    );
    assert!(next.decide(true, "main").is_ok());
}
