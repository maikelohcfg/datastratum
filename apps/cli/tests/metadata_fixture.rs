#![cfg(feature = "fixtures")]

use datastratum_activity::Journal;
use std::process::Command;
use uuid::Uuid;

#[test]
#[ignore = "requires a DataStratum reader fixture environment"]
fn cli_pages_metadata_and_persists_redacted_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let profile = Uuid::new_v4().to_string();
    let invoke = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_datastratum"))
            .arg("--state-dir")
            .arg(dir.path())
            .arg("--connection-id")
            .arg(&profile)
            .arg("--fixture")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let first = invoke(&["schema", "objects", "--schema", "public", "--limit", "2"]);
    let items = first["objects"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let cursor = first["nextAfter"].as_str().unwrap();
    assert_eq!(items.last().unwrap()["name"], cursor);
    let second = invoke(&[
        "schema", "objects", "--schema", "public", "--limit", "2", "--after", cursor,
    ]);
    assert!(second["objects"][0]["name"].as_str().unwrap() > cursor);
    let test = invoke(&["connections", "test"]);
    assert_eq!(test["connected"], true);
    let journal = Journal::open(&dir.path().join("activity.sqlite")).unwrap();
    for page in [&first, &second, &test] {
        assert_eq!(page["context"]["connectionId"], profile);
        let id = Uuid::parse_str(page["context"]["operationId"].as_str().unwrap()).unwrap();
        let events = journal.events(id).unwrap();
        assert_eq!(events.len(), 3);
        assert!(events.last().unwrap().state.is_terminal());
    }
}
