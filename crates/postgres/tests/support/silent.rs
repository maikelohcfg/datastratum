//! A TCP proxy to the fixture whose connections can be silenced, as a network that stops
//! delivering does: once silenced, what either side sends is read and dropped. When one
//! side closes its connection, the proxy closes the other.
//!
//! What a client sends after the silence is kept, per connection, so a test can show
//! which statements the client still tried to send.
#![allow(dead_code)]
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{
    TcpListener, TcpStream,
    tcp::{OwnedReadHalf, OwnedWriteHalf},
};

pub struct Silent {
    pub port: u16,
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    silent: AtomicBool,
    /// Bytes that silence the proxy when a client sends them, before they are forwarded.
    trigger: Mutex<Option<Vec<u8>>>,
    /// Bytes a client must send before the trigger is looked for.
    armed_by: Mutex<Option<Vec<u8>>>,
    /// What each client connection sent once the proxy was silent.
    sent: Mutex<Vec<Sent>>,
}

/// What one client connection sent while the proxy was silent.
#[derive(Clone, Default)]
pub struct Sent {
    /// The connection was opened while the proxy was silent, so its record starts with
    /// its untyped first message (a startup or cancel request).
    pub opened_silent: bool,
    pub bytes: Vec<u8>,
}

impl Silent {
    pub async fn start(fixture_port: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        let shared = state.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(upstream) = TcpStream::connect(("127.0.0.1", fixture_port)).await else {
                    continue;
                };
                let (from_client, to_client) = client.into_split();
                let (from_server, to_server) = upstream.into_split();
                let index = {
                    let mut sent = shared.sent.lock().unwrap();
                    sent.push(Sent {
                        opened_silent: shared.silent.load(Ordering::Acquire),
                        bytes: Vec::new(),
                    });
                    sent.len() - 1
                };
                tokio::spawn(pump(from_client, to_server, shared.clone(), Some(index)));
                tokio::spawn(pump(from_server, to_client, shared.clone(), None));
            }
        });
        Self { port, state }
    }

    /// Silence every connection, those open now and those opened later.
    pub fn silence(&self) {
        self.state.silent.store(true, Ordering::Release);
    }

    /// Silence every connection once a client sends `pattern`, before it is forwarded:
    /// the message that contains it never reaches the server.
    pub fn silence_on(&self, pattern: &[u8]) {
        *self.state.trigger.lock().unwrap() = Some(pattern.to_vec());
    }

    /// As [`Silent::silence_on`], but only once a client has sent `after`: a pattern that
    /// also occurs earlier silences at its first occurrence after `after`.
    pub fn silence_on_after(&self, after: &[u8], pattern: &[u8]) {
        *self.state.armed_by.lock().unwrap() = Some(after.to_vec());
        self.silence_on(pattern);
    }

    pub fn is_silent(&self) -> bool {
        self.state.silent.load(Ordering::Acquire)
    }

    /// What each client connection sent while the proxy was silent, in the order the
    /// connections were opened. Connections that sent nothing then are left out.
    pub fn sent(&self) -> Vec<Sent> {
        self.state
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|s| !s.bytes.is_empty())
            .cloned()
            .collect()
    }
}

/// The SQL text of every simple query and every parsed statement in a record of what a
/// client sent. An untyped first message (a startup or cancel request) is skipped.
pub fn statements(sent: &Sent) -> Vec<String> {
    let mut bytes = sent.bytes.as_slice();
    let mut out = Vec::new();
    if sent.opened_silent && bytes.len() >= 4 {
        let length = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        bytes = &bytes[length.min(bytes.len())..];
    }
    let text = |b: &[u8]| {
        let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    };
    while bytes.len() >= 5 {
        let kind = bytes[0];
        let length = u32::from_be_bytes(bytes[1..5].try_into().unwrap()) as usize;
        let Some(body) = bytes.get(5..1 + length) else {
            break;
        };
        match kind {
            b'Q' => out.push(text(body)),
            b'P' => {
                let name_end = body.iter().position(|c| *c == 0).unwrap_or(body.len());
                out.push(text(body.get(name_end + 1..).unwrap_or_default()));
            }
            _ => {}
        }
        bytes = &bytes[1 + length..];
    }
    out
}

async fn pump(
    mut from: OwnedReadHalf,
    mut to: OwnedWriteHalf,
    state: Arc<State>,
    client: Option<usize>,
) {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match from.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let data = &buffer[..n];
                let contains = |p: &Vec<u8>| data.windows(p.len()).any(|w| w == p.as_slice());
                if client.is_some() {
                    let mut armed_by = state.armed_by.lock().unwrap();
                    let armed = armed_by.is_none();
                    if armed_by.as_ref().is_some_and(contains) {
                        *armed_by = None;
                    }
                    let mut trigger = state.trigger.lock().unwrap();
                    if armed && trigger.as_ref().is_some_and(contains) {
                        state.silent.store(true, Ordering::Release);
                        *trigger = None;
                    }
                }
                if state.silent.load(Ordering::Acquire) {
                    if let Some(index) = client {
                        state.sent.lock().unwrap()[index]
                            .bytes
                            .extend_from_slice(data);
                    }
                } else if to.write_all(data).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = to.shutdown().await;
}
