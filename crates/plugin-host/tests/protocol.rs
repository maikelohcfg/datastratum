use datastratum_core::{Column, Value};
use datastratum_plugin_host::{Destination, Input, Package, Registry, run};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
#[cfg(unix)]
use std::time::Duration;
use tokio::sync::watch;

fn hex(b: &[u8]) -> String {
    b.iter().map(|v| format!("{v:02x}")).collect()
}
fn bundle(entries: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, body, kind) in entries {
        let mut h = tar::Header::new_ustar();
        h.set_entry_type(*kind);
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        builder.append_data(&mut h, name, *body).unwrap();
    }
    builder.into_inner().unwrap()
}
fn manifest(bin: &[u8]) -> serde_json::Value {
    json!({"apiVersion":1,"id":"org.example.test","name":"Test exporter","version":"1.0.0","publisher":"Example","runtime":"process","entrypoint":"worker","os":std::env::consts::OS,"arch":std::env::consts::ARCH,"extension":"md","capabilities":["format-result-page"],"sha256":hex(&Sha256::digest(bin))})
}
fn raw(bin: &[u8]) -> Vec<u8> {
    bundle(&[
        (
            "manifest.json",
            &serde_json::to_vec(&manifest(bin)).unwrap(),
            tar::EntryType::Regular,
        ),
        ("worker", bin, tar::EntryType::Regular),
    ])
}
fn page() -> Input {
    Input {
        columns: vec![Column {
            name: "amount".into(),
            native_type: "numeric".into(),
        }],
        rows: vec![vec![Value::Decimal("9007199254740993.0100".into())]],
    }
}

#[test]
fn archive_shape_signature_and_platform_checked_with_real_ed25519() {
    let bin = b"fixture bytes";
    let json = serde_json::to_vec(&manifest(bin)).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .unwrap()
            .as_ref(),
    )
    .unwrap();
    let proof = |signature: &[u8]| {
        serde_json::to_vec(
            &json!({"publicKey":hex(key.public_key().as_ref()),"signature":hex(signature)}),
        )
        .unwrap()
    };
    let signed = |m: &[u8], worker: &[u8], sig: &[u8]| {
        bundle(&[
            ("manifest.json", m, tar::EntryType::Regular),
            ("worker", worker, tar::EntryType::Regular),
            ("signature.json", sig, tar::EntryType::Regular),
        ])
    };
    let valid = proof(key.sign(&json).as_ref());
    assert_eq!(
        Package::parse(signed(&json, bin, &valid))
            .unwrap()
            .summary()
            .signer,
        Some(hex(&Sha256::digest(key.public_key().as_ref())))
    );
    assert!(Package::parse(signed(&json, bin, &proof(&[3; 64]))).is_err());
    assert!(Package::parse(signed(&json, b"other", &valid)).is_err());
    let mut m = manifest(bin);
    m["arch"] = json!("unknown");
    assert!(Package::parse(signed(&serde_json::to_vec(&m).unwrap(), bin, &valid)).is_err());
    for (name, kind) in [
        ("worker", tar::EntryType::Symlink),
        ("nested/worker", tar::EntryType::Regular),
        ("extra", tar::EntryType::Regular),
    ] {
        assert!(
            Package::parse(bundle(&[
                ("manifest.json", &json, tar::EntryType::Regular),
                (name, bin, kind)
            ]))
            .is_err()
        );
    }
    assert!(
        Package::parse(bundle(&[
            ("manifest.json", &json, tar::EntryType::Regular),
            ("worker", bin, tar::EntryType::Regular),
            ("worker", bin, tar::EntryType::Regular)
        ]))
        .is_err()
    );
    let mut trailing = raw(bin);
    trailing.extend(std::iter::repeat_n(1, 512));
    assert!(Package::parse(trailing).is_err());
}
#[test]
fn trust_is_for_exact_bytes_and_disable_and_uninstall_persist() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plugins.sqlite");
    let data = raw(b"bytes");
    let package = || Package::parse(data.clone()).unwrap();
    let digest = package().summary().fingerprint.clone();
    let mut db = Registry::open(&path).unwrap();
    assert!(Registry::open(&path).is_err());
    assert!(db.install(package(), &digest, false).is_err());
    assert!(db.install(package(), "other", true).is_err());
    db.install(package(), &digest, true).unwrap();
    assert!(db.install(package(), &digest, true).is_err());
    assert!(db.enable("org.example.test", "old", false).is_err());
    db.enable("org.example.test", &digest, false).unwrap();
    drop(db);
    let mut db = Registry::open(&path).unwrap();
    assert!(!db.list().unwrap()[0].enabled);
    assert!(db.load("org.example.test", &digest).is_err());
    db.enable("org.example.test", &digest, true).unwrap();
    assert!(db.load("org.example.test", &digest).is_ok());
    db.remove("org.example.test", &digest).unwrap();
    assert!(db.list().unwrap().is_empty());
}
#[cfg(unix)]
#[tokio::test]
async fn crashed_and_cancelled_workers_leave_host_usable() {
    let worker = |bytes: &[u8]| Package::parse(raw(bytes)).unwrap();
    let (tx, rx) = watch::channel(false);
    let crash = worker(b"#!/bin/sh\nexit 7\n");
    assert!(run(crash, page(), rx.clone(), |_| {}).await.is_err());
    let waiting=worker(b"#!/bin/sh\nread -r request\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocol\":1,\"capabilities\":[\"format-result-page\"]}}'\nread -r request\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"method\":\"progress\",\"params\":{\"rows\":0}}'\nread -r cancel\n");
    let stopped = tokio::time::timeout(
        Duration::from_secs(3),
        run(waiting, page(), rx, |_| {
            tx.send_replace(true);
        }),
    )
    .await
    .unwrap();
    assert!(matches!(stopped, Err("The export was cancelled.")));
    let ok=worker(b"#!/bin/sh\nread -r request\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocol\":1,\"capabilities\":[\"format-result-page\"]}}'\nread -r request\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"rows\":1,\"text\":\"published\"}}'\n");
    let (_live, rx) = watch::channel(false);
    assert_eq!(
        run(ok, page(), rx, |_| {}).await.unwrap().bytes,
        b"published"
    );
}
#[test]
fn concurrent_publication_preserves_existing_output() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("result.md");
    let a = Destination::capture(&path, "md").unwrap();
    let b = Destination::capture(&path, "md").unwrap();
    a.publish(b"first").unwrap();
    assert!(b.publish(b"second").is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"first");
    assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 1);
}
#[tokio::test]
#[ignore = "Set DS_LOCAL_FORMATTER to the independently built Markdown example package"]
async fn independently_compiled_markdown_formatter() {
    let package = Package::read(&PathBuf::from(
        std::env::var_os("DS_LOCAL_FORMATTER").unwrap(),
    ))
    .unwrap();
    let (_tx, rx) = watch::channel(false);
    let mut reports = Vec::new();
    let result = run(package, page(), rx, |n| reports.push(n)).await.unwrap();
    assert_eq!(
        result.bytes,
        b"| amount |\n| --- |\n| 9007199254740993.0100 |\n"
    );
    assert_eq!(reports, vec![1]);
}
