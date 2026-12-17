//! Sessions of assistants trusted through the loopback endpoint (ADR 0027).
use super::*;

const FAMILY: &str = "0123456789abcdef0123456789abcdef";
const SESSION: &str = "fedcba9876543210fedcba9876543210";

fn signed_in(family: &str) -> Trusted {
    Trusted {
        family: family.into(),
        session: SESSION.into(),
        name: "Codex".into(),
    }
}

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
        r.opened_trusted(&p, &signed_in(FAMILY)).unwrap(),
        Pairing::Resumed
    ));
    let id = r.sessions[&p.session].clone();
    assert!(r.paired(&id).is_ok());
    // Labelled with the name approved at sign-in, not the one the assistant sent.
    assert_eq!(p.label, "Same test label");
    assert_eq!(r.clients[&id].view.label, "Codex");
    assert_eq!(r.clients[&id].family.as_deref(), Some(FAMILY));
    let signed_in = r.clients[&id].view.signed_in.clone().unwrap();
    assert_eq!(
        (signed_in.trust_id.as_str(), signed_in.session_id.as_str()),
        (FAMILY, SESSION)
    );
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
            .any(|s| s.contains("Trusted assistant session opened") && s.contains(&FAMILY[..8]))
    );
    // The client ends with its session.
    r.close(&p.session).unwrap();
    assert!(r.paired(&id).is_err());
    assert!(!r.clients.contains_key(&id));
}

#[test]
fn sessions_of_one_family_are_separate_clients() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let (a, b) = (trusted(1), trusted(2));
    r.opened_trusted(&a, &signed_in(FAMILY)).unwrap();
    r.opened_trusted(&b, &signed_in(FAMILY)).unwrap();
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
fn ended_trusted_sessions_never_push_out_paired_clients() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let stdio = peer(250, Some(9));
    let (id, code) = pair(&mut r, &c, now, &stdio);
    r.confirm(&id, &code).unwrap();
    r.close(&stdio.session).unwrap();
    for n in 0..(MAX_CLIENTS as u8 + 10).min(240) {
        let p = trusted(n);
        r.opened_trusted(&p, &signed_in(FAMILY)).unwrap();
        r.close(&p.session).unwrap();
    }
    assert!(r.clients.contains_key(&id));
    assert_eq!(r.clients.len(), 1);
}

#[test]
fn a_sign_in_name_that_imitates_another_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    for name in ["", " ", "Co\u{202E}dex", "Co\u{200B}dex", "Co\u{0007}dex"] {
        let t = Trusted {
            family: FAMILY.into(),
            session: SESSION.into(),
            name: name.into(),
        };
        assert!(r.opened_trusted(&trusted(1), &t).is_err(), "{name:?}");
    }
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
        assert!(r.opened_trusted(&trusted(1), &signed_in(family)).is_err());
    }
    let p = trusted(1);
    r.opened_trusted(&p, &signed_in(FAMILY)).unwrap();
    assert!(r.opened_trusted(&p, &signed_in(FAMILY)).is_err());
    assert!(r.opened(&c, now, &p).is_err());
    let q = peer(2, None);
    r.opened(&c, now, &q).unwrap();
    assert!(r.opened_trusted(&q, &signed_in(FAMILY)).is_err());
}

/// The operator and the interface tell a signed-in session from any other by what the
/// endpoint verified. A companion that uses the same name still needs its own code.
#[test]
fn the_name_of_a_trusted_assistant_earns_a_companion_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    r.opened_trusted(&trusted(1), &signed_in(FAMILY)).unwrap();
    let mut imitator = peer(2, None);
    imitator.label = "Codex".into();
    assert!(matches!(
        r.opened(&c, now, &imitator).unwrap(),
        Pairing::Unpaired
    ));
    assert!(!r.sessions.contains_key(&imitator.session));
    let (id, code) = r.test_code(&c, now, &imitator.session);
    r.confirm(&id, &code).unwrap();
    let client = &r.clients[&r.sessions[&imitator.session]];
    assert_eq!(client.view.label, "Codex");
    assert!(client.view.signed_in.is_none() && client.family.is_none());
}
