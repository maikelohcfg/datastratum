//! A packaged build refuses any command that is registered in `main.rs` but
//! missing from the app manifest in `build.rs` or from the `main-shell`
//! capability. Tauri's mock builder skips that check, so compare the three
//! lists here, in both directions, and name every difference.

use std::collections::BTreeSet;

fn between<'a>(source: &'a str, start: &str, end: char) -> &'a str {
    let from = source
        .find(start)
        .unwrap_or_else(|| panic!("{start} not found"))
        + start.len();
    let to = source[from..].find(end).unwrap() + from;
    &source[from..to]
}

fn registered() -> BTreeSet<String> {
    between(include_str!("main.rs"), "tauri::generate_handler![", ']')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .map(|line| {
            assert!(
                !line.starts_with('#'),
                "conditional handler {line}: compare it explicitly"
            );
            line.trim_end_matches(',')
                .rsplit("::")
                .next()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn manifest() -> BTreeSet<String> {
    between(
        include_str!("../build.rs"),
        "AppManifest::new().commands(&[",
        ']',
    )
    .lines()
    .filter_map(|line| line.trim().strip_prefix('"')?.strip_suffix("\","))
    .map(str::to_owned)
    .collect()
}

fn capability() -> BTreeSet<String> {
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let capability = config["app"]["security"]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|capability| capability["identifier"] == "main-shell")
        .unwrap();
    assert_eq!(
        capability["windows"],
        serde_json::json!(["main", "workbench-*"])
    );
    capability["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .filter_map(|permission| permission.strip_prefix("allow-"))
        .map(|command| command.replace('-', "_"))
        .collect()
}

fn differences(left: (&str, &BTreeSet<String>), right: (&str, &BTreeSet<String>)) -> Vec<String> {
    let mut found = Vec::new();
    for name in left.1.difference(right.1) {
        found.push(format!("{name}: in {} but not in {}", left.0, right.0));
    }
    for name in right.1.difference(left.1) {
        found.push(format!("{name}: in {} but not in {}", right.0, left.0));
    }
    found
}

#[test]
fn every_registered_command_is_in_the_manifest_and_the_capability() {
    let (registered, manifest, capability) = (registered(), manifest(), capability());
    assert!(registered.contains("shell_ready") && registered.len() > 100);
    let mut found = differences(("main.rs", &registered), ("build.rs", &manifest));
    found.extend(differences(
        ("build.rs", &manifest),
        ("the main-shell capability", &capability),
    ));
    assert!(
        found.is_empty(),
        "command lists differ:\n{}",
        found.join("\n")
    );
}

/// Every command the page gate carries out from a replaced page must exist, so that a
/// renamed command cannot leave its old name on the list while the new one is refused.
#[test]
fn every_command_on_the_page_gate_stop_list_is_registered() {
    let registered = registered();
    let stops = crate::workbench_windows::page::STOPS;
    let mut seen = BTreeSet::new();
    for name in stops {
        assert!(
            registered.contains(*name),
            "{name} is not a registered command"
        );
        assert!(seen.insert(*name), "{name} is listed twice");
    }
    assert!(!stops.contains(&"workbench_page"));
}
