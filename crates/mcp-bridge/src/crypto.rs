use crate::{Peer, invalid, private, wire::*};
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{self, Ed25519KeyPair, KeyPair},
};
use std::io;
pub(crate) type Key = Ed25519KeyPair;
pub(crate) fn hex(b: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &n in b {
        s.push(HEX[(n >> 4) as usize] as char);
        s.push(HEX[(n & 15) as usize] as char);
    }
    s
}
pub(crate) fn decode<const N: usize>(s: &str) -> io::Result<[u8; N]> {
    fn digit(c: u8) -> io::Result<u8> {
        match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            _ => Err(invalid()),
        }
    }
    if s.len() != N * 2 {
        return Err(invalid());
    }
    let mut out = [0; N];
    for (c, b) in s.as_bytes().chunks_exact(2).zip(&mut out) {
        *b = digit(c[0])? * 16 + digit(c[1])?;
    }
    Ok(out)
}
pub(crate) fn nonce<const N: usize>() -> io::Result<String> {
    let mut b = [0; N];
    SystemRandom::new().fill(&mut b).map_err(|_| private())?;
    Ok(hex(&b))
}
pub(crate) fn key() -> io::Result<Key> {
    let doc = Key::generate_pkcs8(&SystemRandom::new()).map_err(|_| private())?;
    Key::from_pkcs8(doc.as_ref()).map_err(|_| private())
}
pub(crate) fn pubkey(k: &Key) -> String {
    hex(k.public_key().as_ref())
}
fn material(role: &str, challenge: &str) -> String {
    format!("DataStratum MCP {role} v1\n{challenge}")
}
pub(crate) fn sign(k: &Key, role: &str, challenge: &str) -> String {
    hex(k.sign(material(role, challenge).as_bytes()).as_ref())
}
/// The y-coordinates (sign bit cleared) of the eight Ed25519 points of small
/// order: 1, p - 1, 0 and the two order-8 values, little-endian.
const SMALL_ORDER_Y: [[u8; 32]; 5] = {
    let mut one = [0; 32];
    one[0] = 1;
    let mut minus_one = [0xff; 32];
    minus_one[0] = 0xec;
    minus_one[31] = 0x7f;
    [
        one,
        minus_one,
        [0; 32],
        [
            0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef,
            0x98, 0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88,
            0x6d, 0x53, 0xfc, 0x05,
        ],
        [
            0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10,
            0x67, 0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77,
            0x92, 0xac, 0x03, 0x7a,
        ],
    ]
};
/// A point encoding is acceptable when its y-coordinate is canonical (below
/// p = 2^255 - 19) and the point is not one of the eight of small order.
/// `ring` checks the rest: that the point is on the curve and that S < L.
fn strong_point(bytes: &[u8; 32]) -> bool {
    let mut y = *bytes;
    y[31] &= 0x7f;
    let mut p = [0xff; 32];
    p[0] = 0xed;
    p[31] = 0x7f;
    let canonical = y.iter().rev().cmp(p.iter().rev()).is_lt();
    canonical && !SMALL_ORDER_Y.contains(&y)
}
/// Whether a hex Ed25519 public key may identify a client. A weak or
/// non-canonical key could be "proven" without its private key.
pub fn strong_key(key: &str) -> bool {
    decode::<32>(key).is_ok_and(|key| strong_point(&key))
}
fn verify(key: &str, msg: &str, sig: &str) -> io::Result<()> {
    let key = decode::<32>(key)?;
    let sig = decode::<64>(sig)?;
    let r: &[u8; 32] = sig[..32].try_into().map_err(|_| invalid())?;
    if !strong_point(&key) || !strong_point(r) {
        return Err(private());
    }
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(msg.as_bytes(), &sig)
        .map_err(|_| private())
}
/// Bidirectional overrides and invisible characters let one label imitate
/// another in the operator's list.
pub fn deceptive(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2065}'..='\u{2069}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}
fn transcript(hello: &Hello, session: &str, host: &str) -> io::Result<String> {
    decode::<16>(session)?;
    decode::<32>(host)?;
    decode::<32>(&hello.key)?;
    decode::<32>(&hello.nonce)?;
    if hello.label.trim().is_empty()
        || hello.label.len() > 128
        || hello.label.chars().any(|c| c.is_control() || deceptive(c))
    {
        return Err(invalid());
    }
    if !strong_key(&hello.key) {
        return Err(private());
    }
    if let Some(k) = &hello.client {
        if !strong_key(k) {
            return Err(private());
        }
        if k == &hello.key || k == host {
            return Err(private());
        }
    }
    if host == hello.key {
        return Err(private());
    }
    let label = hex(ring::digest::digest(&ring::digest::SHA256, hello.label.as_bytes()).as_ref());
    Ok(format!(
        "DataStratum MCP client proof v1\n{session}\n{host}\n{}\n{}\n{}\n{label}",
        hello.key,
        hello.nonce,
        hello.client.as_deref().unwrap_or("-")
    ))
}
pub(crate) fn offer(hello: Hello, key: &Key) -> io::Result<(Offer, Peer)> {
    let session = nonce::<16>()?;
    let host_key = pubkey(key);
    let challenge = transcript(&hello, &session, &host_key)?;
    let signature = sign(key, "desktop", &challenge);
    let peer = Peer {
        session: session.clone(),
        label: hello.label,
        bridge_key: hello.key,
        client_key: hello.client,
    };
    Ok((
        Offer {
            session,
            host_key,
            challenge,
            signature,
        },
        peer,
    ))
}
pub(crate) fn verify_host(offer: &Offer, hello: &Hello) -> io::Result<()> {
    if offer.challenge != transcript(hello, &offer.session, &offer.host_key)? {
        return Err(private());
    }
    verify(
        &offer.host_key,
        &material("desktop", &offer.challenge),
        &offer.signature,
    )
}
pub(crate) fn verify_peer(offer: &Offer, peer: &Peer, proof: Proof) -> io::Result<()> {
    verify(
        &peer.bridge_key,
        &material("bridge", &offer.challenge),
        &proof.bridge,
    )?;
    match (&peer.client_key, &proof.client) {
        (Some(key), Some(sig)) => verify(key, &offer.challenge, sig),
        (None, None) => Ok(()),
        _ => Err(private()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL_ORDER: [&str; 8] = [
        "0100000000000000000000000000000000000000000000000000000000000000",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000080",
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85",
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa",
    ];

    fn hello(client: &str) -> Hello {
        Hello {
            key: pubkey(&key().unwrap()),
            nonce: nonce::<32>().unwrap(),
            label: "Weak key test".into(),
            client: Some(client.into()),
        }
    }

    #[test]
    fn small_order_and_non_canonical_keys_are_refused() {
        for weak in SMALL_ORDER {
            assert!(!strong_key(weak), "{weak}");
            assert!(offer(hello(weak), &key().unwrap()).is_err(), "{weak}");
        }
        // y = p and y = p + 1 encode 0 and 1 non-canonically.
        for weak in [
            "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        ] {
            assert!(!strong_key(weak), "{weak}");
        }
        let honest = key().unwrap();
        assert!(strong_key(&pubkey(&honest)));
        assert!(offer(hello(&pubkey(&honest)), &key().unwrap()).is_ok());
    }

    #[test]
    fn labels_cannot_hide_or_reorder_text() {
        let honest = pubkey(&key().unwrap());
        for label in [
            "Codex\u{202E}xedoC",
            "Co\u{200B}dex",
            "Codex\u{2066}",
            "\u{FEFF}Codex",
            "Co\u{00AD}dex",
            "Codex\u{200F}",
            "Codex\u{2065}",
            "Codex\u{E0041}\u{E007F}",
            "Codex\u{FE0F}",
        ] {
            let mut h = hello(&honest);
            h.label = label.into();
            assert!(offer(h, &key().unwrap()).is_err(), "{label:?}");
        }
        let mut h = hello(&honest);
        h.label = "Codex — Ünïcode 文字".into();
        assert!(offer(h, &key().unwrap()).is_ok());
    }

    #[test]
    fn the_forged_identity_signature_is_refused() {
        // Public key = identity, R = identity, S = 0 satisfies the plain
        // verification equation for every message.
        let identity = SMALL_ORDER[0];
        let forged = format!("{identity}{}", "00".repeat(32));
        for challenge in ["first challenge", "second challenge"] {
            assert!(verify(identity, challenge, &forged).is_err());
        }
        // A small-order R is refused even with an honest key.
        let honest = key().unwrap();
        let mut sig = sign(&honest, "bridge", "message");
        assert!(verify(&pubkey(&honest), &material("bridge", "message"), &sig).is_ok());
        sig.replace_range(..64, identity);
        assert!(verify(&pubkey(&honest), &material("bridge", "message"), &sig).is_err());
    }
}
