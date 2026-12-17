//! Sessions of assistants trusted through the loopback endpoint (ADR 0027).
use super::*;

const FAMILY: &str = "0123456789abcdef0123456789abcdef";

fn trusted(n: u8) -> Peer {
    Peer {
        // An offered client key must not make a trusted session resumable.
        client_key: Some(format!("{:064x}", 200 + u32::from(n))),
        ..peer(n, None)
    }
}

#[test]
fn a_trusted_session_is_paired_without_a_grant_or_a_pairing_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let p = trusted(1);
    assert!(matches!(
        r.opened_trusted(&p, FAMILY).unwrap(),
        Pairing::Resumed
    ));
    let id = r.sessions[&p.session].clone();
    assert!(r.paired(&id).is_ok());
    // Trust alone opens no database.
    assert!(r.admitted(&p.session).is_err());
    assert!(r.clients[&id].grant.is_none());
    // No code or pairing window ever exists for a trusted session.
    assert_eq!(
        r.request_pairing(&c, now, &p.session).unwrap(),
        Err("session_ended")
    );
    assert!(r.pairs.is_empty());
    // It has no verified client key, so nothing it is approved can outlive it.
    assert!(r.clients[&id].key.is_none());
    assert!(r.clients[&id].view.client_key_fingerprint.is_none());
    assert!(r.verified_client_key(&id, &p.session).is_err());
    assert!(
        r.store
            .activity()
            .unwrap()
            .iter()
            .any(|s| s.contains("Trusted assistant session opened"))
    );
    r.close(&p.session).unwrap();
    assert!(r.paired(&id).is_err());
    assert!(!r.clients[&id].view.connected);
}

#[test]
fn sessions_of_one_family_are_separate_clients() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let (a, b) = (trusted(1), trusted(2));
    r.opened_trusted(&a, FAMILY).unwrap();
    r.opened_trusted(&b, FAMILY).unwrap();
    let (ida, idb) = (
        r.sessions[&a.session].clone(),
        r.sessions[&b.session].clone(),
    );
    assert_ne!(ida, idb);
    r.close(&a.session).unwrap();
    assert!(r.paired(&ida).is_err());
    assert!(r.paired(&idb).is_ok());
}

#[test]
fn a_trusted_session_needs_a_family_and_a_fresh_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    for family in [
        "",
        "0123456789ABCDEF0123456789ABCDEF",
        &FAMILY[1..],
        "family",
    ] {
        assert!(r.opened_trusted(&trusted(1), family).is_err());
    }
    let p = trusted(1);
    r.opened_trusted(&p, FAMILY).unwrap();
    assert!(r.opened_trusted(&p, FAMILY).is_err());
    assert!(r.opened(&c, now, &p).is_err());
    let q = peer(2, None);
    r.opened(&c, now, &q).unwrap();
    assert!(r.opened_trusted(&q, FAMILY).is_err());
}
