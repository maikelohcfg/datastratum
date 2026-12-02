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
fn verify(key: &str, msg: &str, sig: &str) -> io::Result<()> {
    signature::UnparsedPublicKey::new(&signature::ED25519, decode::<32>(key)?)
        .verify(msg.as_bytes(), &decode::<64>(sig)?)
        .map_err(|_| private())
}
fn transcript(hello: &Hello, session: &str, host: &str) -> io::Result<String> {
    decode::<16>(session)?;
    decode::<32>(host)?;
    decode::<32>(&hello.key)?;
    decode::<32>(&hello.nonce)?;
    if hello.label.trim().is_empty()
        || hello.label.len() > 128
        || hello.label.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    if let Some(k) = &hello.client {
        decode::<32>(k)?;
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
