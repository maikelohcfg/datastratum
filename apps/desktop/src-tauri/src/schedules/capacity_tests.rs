use crate::background_jobs::{FULL, Jobs};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The parent fixture pauses a real scheduled PostgreSQL backup during its final verification.
pub(super) fn manual_capture_during_scheduled_backup(
    jobs: &Jobs,
    session: &str,
    call: &impl Fn(&'static str, Value) -> Result<Value, Value>,
) {
    let second = jobs.admit().unwrap();
    let third = jobs.admit().unwrap();
    let request = Uuid::new_v4().to_string();
    let args = json!({"sessionId":session, "requestId": request, "schema":"public"});
    let refused = call("snapshot_start", args.clone()).unwrap_err();
    assert_eq!(refused["message"], FULL);
    assert!(call("snapshot_status", args.clone()).is_err());
    drop(third);
    let capturing = call("snapshot_start", args.clone()).unwrap();
    assert_eq!(capturing["phase"], "capturing");
    assert_eq!(
        call("snapshot_start", args.clone()).unwrap()["requestId"],
        request
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = call("snapshot_status", args.clone()).unwrap();
        if status["phase"] != "capturing" {
            assert_eq!(status["phase"], "completed", "{status}");
            let replay = call("snapshot_start", args.clone()).unwrap();
            assert_eq!(replay["receipt"], status["receipt"]);
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(30));
    }
    drop(second);
}
