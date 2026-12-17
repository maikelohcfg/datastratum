//! The endpoint switch, the installation's port and revocation while off.
use super::{AssistantTrust, store::TrustStore, tests::record};
use datastratum_assistant_endpoint::Store;
use datastratum_core::{McpAssistantEndpointStatus as Status, McpAssistantsState};
use std::{net::TcpListener, path::Path};

const A: &str = "0123456789abcdef0123456789abcdef";

fn port_of(state: &McpAssistantsState) -> u16 {
    state.endpoint.port.unwrap()
}

async fn launched(dir: &Path) -> AssistantTrust {
    let host = AssistantTrust::new(dir.to_owned());
    host.launch().await;
    host
}

#[tokio::test]
async fn never_enabled_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(state.endpoint.status, Status::Off);
    assert!(state.endpoint.port.is_none() && state.trusts.is_empty());
    assert!(!host.end_session("x").await);
    assert!(host.revoke_trust(A).await.is_ok());
    host.set_enabled(false).await;
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn the_first_enable_keeps_its_port_and_off_closes_the_listener() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    let on = host.set_enabled(true).await;
    assert_eq!(on.status, Status::On);
    let port = on.port.unwrap();
    assert!((49152..=65535).contains(&port));
    assert_eq!(
        on.url.as_deref(),
        Some(&*format!("http://127.0.0.1:{port}/mcp"))
    );
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
    let off = host.set_enabled(false).await;
    assert_eq!(off.status, Status::Off);
    assert!(off.url.is_none());
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    assert_eq!(host.set_enabled(true).await.port, Some(port));
    host.shutdown().await;
    drop(host);
    // A relaunch keeps the operator's choice and the port.
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(state.endpoint.status, Status::On);
    assert_eq!(port_of(&state), port);
    host.set_enabled(false).await;
    host.shutdown().await;
    drop(host);
    let host = launched(dir.path()).await;
    assert_eq!(host.state().await.endpoint.status, Status::Off);
}

#[tokio::test]
async fn a_taken_port_keeps_the_endpoint_off_with_the_impostor_warning() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    let port = host.set_enabled(true).await.port.unwrap();
    host.shutdown().await;
    drop(host);
    let squatter = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(state.endpoint.status, Status::PortInUse);
    assert!(state.endpoint.message.is_some() && state.endpoint.warning.is_some());
    assert!(state.endpoint.url.is_none());
    // The port is kept: switching on again tries the same one.
    let again = host.set_enabled(true).await;
    assert_eq!((again.status, again.port), (Status::PortInUse, Some(port)));
    drop(squatter);
    assert_eq!(host.set_enabled(true).await.status, Status::On);
}

#[tokio::test]
async fn stored_trust_is_listed_and_revocable_while_off() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    host.set_enabled(true).await;
    host.set_enabled(false).await;
    host.shutdown().await;
    drop(host);
    TrustStore::open(dir.path())
        .unwrap()
        .save(&record(A))
        .unwrap();
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(state.endpoint.status, Status::Off);
    assert_eq!(state.trusts.len(), 1);
    assert_eq!(state.trusts[0].id, A);
    host.revoke_trust(A).await.unwrap();
    let state = host.state().await;
    assert!(state.trusts.is_empty());
    assert_eq!(state.ended[0].trust_id, A);
    host.shutdown().await;
    drop(host);
    assert!(
        TrustStore::open(dir.path())
            .unwrap()
            .load()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn an_unsaved_revocation_while_off_blocks_the_endpoint_until_saved() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    host.set_enabled(true).await;
    host.set_enabled(false).await;
    host.shutdown().await;
    drop(host);
    TrustStore::open(dir.path())
        .unwrap()
        .save(&record(A))
        .unwrap();
    let host = launched(dir.path()).await;
    assert_eq!(host.state().await.trusts.len(), 1);
    // Only the journal fails: its temporary file cannot be created.
    let blocker = dir
        .path()
        .join("assistant-trust")
        .join("revocations.journal.tmp");
    std::fs::create_dir(&blocker).unwrap();
    assert!(host.revoke_trust(A).await.is_err());
    let view = host.state().await.trusts[0].clone();
    assert!(view.disabled && view.removal_pending && view.restart_restores);
    let refused = host.set_enabled(true).await;
    assert_eq!(refused.status, Status::Failed);
    assert!(
        refused
            .message
            .unwrap()
            .contains("could not save the revocation")
    );
    assert!(refused.url.is_none());
    std::fs::remove_dir(&blocker).unwrap();
    // The next read retries and saves the revocation.
    assert!(host.state().await.trusts.is_empty());
    assert_eq!(host.set_enabled(true).await.status, Status::On);
    assert!(host.state().await.trusts.is_empty());
}
