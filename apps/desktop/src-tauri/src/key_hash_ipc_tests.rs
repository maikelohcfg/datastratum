use crate::{editor_commands::test_invoke as invoke, key_test_window::SavedWindow};
use serde_json::{Value, json};
use tauri::WebviewWindowBuilder;

const KEY: &[u8] = b"ds:proof:hash:\x00\xff";
const FIELD: &[u8] = b"sku:\x00\xff";
const VALUE: &[u8] = b"\x00\xffA\r\n";

fn position(items: &Value, bytes: &[u8]) -> usize {
    items
        .as_array()
        .unwrap()
        .iter()
        .position(|k| k == &json!(bytes))
        .unwrap()
}

#[test]
#[ignore = "requires scripts/check-key-hash-desktop.py and a disposable TLS server"]
fn live_pinned_hash_ownership_and_recovery() {
    let mut window = SavedWindow::new("Binary hash fixture");
    let keys = window
        .call("key_scan_start", json!({"generation":1}))
        .unwrap();
    assert_eq!(keys["end"], "complete");
    let inspect = |key: &[u8]| json!({"generation":1,"pageId":keys["pageId"],"index":position(&keys["keys"],key)});
    let cap = window.call("key_inspect", inspect(KEY)).unwrap()["hashCaptureId"].clone();
    assert!(cap.is_string());
    let other_key = window.call("key_inspect", inspect(b"db-one-only")).unwrap();
    assert!(other_key["hashCaptureId"].is_null());
    assert_eq!(
        window
            .call("key_hash_open", json!({"captureId":cap}))
            .unwrap_err()["kind"],
        "stale"
    );
    let again = window.call("key_inspect", inspect(KEY)).unwrap();
    let open = json!({"captureId":again["hashCaptureId"]});
    let pin = window.call("key_hash_open", open.clone()).unwrap();
    assert_eq!(window.call("key_hash_open", open).unwrap(), pin);
    assert_eq!(pin["key"], json!(KEY));
    assert_eq!(pin["target"], window.target);
    assert_eq!(pin["verifiedTls"], true);
    let reported = std::env::var("DS_KEY_USERNAME").unwrap() == "ds_reader";
    assert_eq!(pin["dedicatedReads"], reported);

    // Independent Keys activity must not retarget the pinned tab.
    window.call("key_inspect", inspect(b"db-one-only")).unwrap();
    window
        .call("key_scan_start", json!({"generation":2}))
        .unwrap();
    let id = &pin["hashId"];
    let start = json!({"hashId":id,"generation":1});
    let wrong_window = WebviewWindowBuilder::new(&window.app, "other", Default::default())
        .build()
        .unwrap();
    let foreign = json!({"sessionId":window.target["sessionId"],"hashId":id,"generation":1});
    assert!(invoke(&wrong_window, "key_hash_start", foreign).is_err());
    let page = window.call("key_hash_start", start.clone()).unwrap();
    assert_eq!(window.call("key_hash_start", start).unwrap(), page);
    assert_eq!(page["end"], "complete");
    let read = |field: &[u8]| json!({"hashId":id,"pageId":page["pageId"],"index":position(&page["fields"],field)});
    let mut forged = read(FIELD);
    forged["hashId"] = json!("foreign-pin");
    assert_eq!(
        window.call("key_hash_read", forged).unwrap_err()["kind"],
        "stale"
    );
    let mut forged = read(FIELD);
    forged["pageId"] = keys["pageId"].clone();
    assert_eq!(
        window.call("key_hash_read", forged).unwrap_err()["kind"],
        "stale"
    );
    let read_binary = window.call("key_hash_read", read(FIELD)).unwrap();
    assert_eq!(read_binary["value"], json!({"kind":"bytes","bytes":VALUE}));
    let empty = window.call("key_hash_read", read(b"")).unwrap();
    assert_eq!(empty["value"], json!({"kind":"bytes","bytes":[]}));
    let large = window.call("key_hash_read", read(b"oversize")).unwrap();
    assert_eq!(large["value"], json!({"kind":"oversize","length":"4097"}));
    assert_eq!(large["sessionEnded"], !reported);
    if reported {
        assert_eq!(
            window.call("key_hash_read", read(FIELD)).unwrap()["value"],
            read_binary["value"]
        );
        let restart = window
            .call("key_hash_start", json!({"hashId":id,"generation":2}))
            .unwrap();
        assert_ne!(restart["pageId"], page["pageId"]);
        assert_eq!(
            window.call("key_hash_read", read(FIELD)).unwrap_err()["kind"],
            "stale"
        );
    } else {
        assert_eq!(
            window.call("key_hash_read", read(FIELD)).unwrap_err()["kind"],
            "session_ended"
        );
    }

    let old_target = window.target.clone();
    window.target = window.call("key_reopen", json!({})).unwrap();
    assert_ne!(window.target["sessionId"], old_target["sessionId"]);
    let new_pin = window
        .call("key_hash_resume", json!({"hashId":id}))
        .unwrap();
    let new_id = &new_pin["hashId"];
    assert_eq!(new_pin["key"], json!(KEY));
    assert_eq!(new_pin["target"], window.target);
    assert_ne!(new_id, id);
    assert_eq!(
        window
            .call("key_hash_resume", json!({"hashId":id}))
            .unwrap(),
        new_pin
    );
    assert_eq!(
        window
            .call("key_hash_start", json!({"hashId":id,"generation":1}))
            .unwrap_err()["kind"],
        "stale"
    );
    let renewed = window
        .call("key_hash_start", json!({"hashId":new_id,"generation":1}))
        .unwrap();
    let read_new = json!({"hashId":new_id,"pageId":renewed["pageId"],"index":position(&renewed["fields"],FIELD)});
    assert_eq!(
        window.call("key_hash_read", read_new.clone()).unwrap()["value"],
        read_binary["value"]
    );
    window.change_revision();
    assert_eq!(
        window.call("key_hash_read", read_new).unwrap_err()["kind"],
        "session_ended"
    );
    let count: u32 = window
        .journal()
        .query_row(
            "SELECT COUNT(DISTINCT session_id) FROM operation WHERE action='key_hash_read'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
}
