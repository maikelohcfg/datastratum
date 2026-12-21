//! The native driver decodes a complete server frame before yielding a row.
//! Enforce the native frame limit on decrypted input before the driver's buffer
//! can grow to the advertised size. Retain PostgreSQL's command tag and
//! transaction status, which the driver's row stream otherwise discards.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::oneshot;
use tokio_postgres::Socket;
use tokio_postgres::tls::{ChannelBinding, MakeTlsConnect, TlsConnect, TlsStream};

pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct WireState {
    pub exceeded: AtomicBool,
    /// The server reported, as FATAL to a running statement, that it ended this backend.
    pub server_ended: AtomicBool,
    /// After an oversized frame was refused, whether the server then answered with
    /// ReadyForQuery and the session ended without a transaction open.
    pub drained: Mutex<Option<oneshot::Receiver<bool>>>,
    pub transaction: AtomicU8,
    pub command: Mutex<Option<String>>,
    dialect: Mutex<Dialect>,
    /// The session's bound on each statement's answer, in milliseconds; 0 is the default.
    /// Kept here rather than in the session, whose size other enums hold inline.
    pub statement_wait: AtomicU64,
}

#[derive(Default)]
struct Dialect {
    major: Option<u32>,
    standard_strings: Option<bool>,
    encoding: Option<String>,
}

impl WireState {
    pub(crate) fn editor_dialect(&self) -> Option<(u32, bool, String)> {
        let dialect = self.dialect.lock().ok()?;
        Some((
            dialect.major?,
            dialect.standard_strings?,
            dialect.encoding.clone()?,
        ))
    }

    fn parameter(&self, bytes: &[u8]) {
        let Some(separator) = bytes.iter().position(|b| *b == 0) else {
            return;
        };
        let (name, value) = bytes.split_at(separator);
        let mut dialect = self.dialect.lock().expect("session dialect");
        let value = value
            .strip_prefix(&[0])
            .and_then(|v| v.strip_suffix(&[0]))
            .and_then(|v| std::str::from_utf8(v).ok());
        match name {
            b"server_version" => {
                dialect.major =
                    value.and_then(|v| v.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok())
            }
            b"standard_conforming_strings" => {
                dialect.standard_strings = match value {
                    Some("on") => Some(true),
                    Some("off") => Some(false),
                    _ => None,
                }
            }
            b"client_encoding" => {
                dialect.encoding = value
                    .filter(|v| v.len() <= 32 && v.is_ascii())
                    .map(str::to_owned)
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct FrameHeader {
    header: [u8; 5],
    header_bytes: usize,
    remaining_body: usize,
    control_body: Vec<u8>,
    /// The refused frame's body length and the bytes of this read that followed its header.
    refused: Option<(usize, Vec<u8>)>,
}

impl FrameHeader {
    fn check(&mut self, mut input: &[u8], wire: &WireState) -> io::Result<()> {
        while !input.is_empty() {
            if self.remaining_body > 0 {
                let consumed = self.remaining_body.min(input.len());
                self.remaining_body -= consumed;
                if matches!(self.header[0], b'C' | b'Z') {
                    self.control_body.extend_from_slice(&input[..consumed]);
                    if self.remaining_body == 0 {
                        self.record_control(wire)?;
                    }
                } else if self.header[0] == b'S' {
                    // Arbitrary settings can be large. Only three short ParameterStatus
                    // values affect native SQL parsing, including mid-session changes.
                    let copy = consumed.min(256_usize.saturating_sub(self.control_body.len()));
                    self.control_body.extend_from_slice(&input[..copy]);
                    if self.remaining_body == 0 {
                        wire.parameter(&self.control_body);
                        self.control_body.clear();
                    }
                }
                input = &input[consumed..];
                continue;
            }
            let used = (self.header.len() - self.header_bytes).min(input.len());
            self.header[self.header_bytes..self.header_bytes + used]
                .copy_from_slice(&input[..used]);
            self.header_bytes += used;
            input = &input[used..];
            if self.header_bytes == 5 {
                let [tag, a, b, c, d] = self.header;
                let length = u32::from_be_bytes([a, b, c, d]) as usize;
                if length >= MAX_FRAME_BYTES {
                    wire.exceeded.store(true, Ordering::Release);
                    self.refused = Some((length - 4, input.to_vec()));
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "PostgreSQL frame exceeded budget",
                    ));
                }
                self.remaining_body = length.checked_sub(4).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "PostgreSQL frame length")
                })?;
                if (tag == b'C' && !(2..=128).contains(&self.remaining_body))
                    || (tag == b'Z' && self.remaining_body != 1)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "PostgreSQL control frame length",
                    ));
                }
                self.header_bytes = 0;
            }
        }
        Ok(())
    }

    fn record_control(&mut self, wire: &WireState) -> io::Result<()> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "PostgreSQL control frame");
        if self.header[0] == b'Z' {
            let byte = self.control_body[0];
            if !matches!(byte, b'I' | b'T' | b'E') {
                return Err(invalid());
            }
            wire.transaction.store(byte, Ordering::Release);
        } else {
            let tag = self.control_body.strip_suffix(&[0]).ok_or_else(invalid)?;
            let text = std::str::from_utf8(tag).map_err(|_| invalid())?;
            *wire.command.lock().expect("command tag") = Some(text.to_owned());
        }
        self.control_body.clear();
        Ok(())
    }
}

pub(crate) struct LimitedStream<S> {
    /// Taken by the drain after an oversized frame was refused.
    stream: Option<S>,
    header: FrameHeader,
    wire: Arc<WireState>,
}

impl<S> LimitedStream<S> {
    pub fn new(stream: S, wire: Arc<WireState>) -> Self {
        Self {
            stream: Some(stream),
            wire,
            header: FrameHeader::default(),
        }
    }

    fn stream(&mut self) -> io::Result<&mut S> {
        self.stream
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "PostgreSQL frame refused"))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> AsyncRead for LimitedStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let start = buf.filled().len();
        ready!(Pin::new(this.stream()?).poll_read(cx, buf))?;
        if let Err(error) = this.header.check(&buf.filled()[start..], &this.wire) {
            buf.set_filled(start);
            // The driver stops at this error. The rest of the server's reply goes to a
            // drain instead, so the session can still end with the server's answer.
            // Only a refusal hands the stream off, and only where a runtime can drain it.
            if let Some((body, read)) = this.header.refused.take()
                && let Ok(runtime) = tokio::runtime::Handle::try_current()
                && let Some(stream) = this.stream.take()
            {
                let (sent, outcome) = oneshot::channel();
                *this.wire.drained.lock().expect("drain outcome") = Some(outcome);
                runtime.spawn(async move {
                    let answered =
                        tokio::time::timeout(crate::ROLLBACK_WAIT, drain(stream, body, read))
                            .await
                            .is_ok_and(|answered| answered);
                    let _ = sent.send(answered);
                });
            }
            return Poll::Ready(Err(error));
        }
        Poll::Ready(Ok(()))
    }
}

/// Read and discard the rest of the server's reply after a refused frame, without
/// buffering it, until ReadyForQuery. With a transaction open, ask for `ROLLBACK` once,
/// never `COMMIT`, and read on until a ReadyForQuery shows none open. Then send Terminate. Returns whether the
/// server answered with no transaction open.
async fn drain<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    mut skip: usize,
    mut read: Vec<u8>,
) -> bool {
    const ROLLBACK: &[u8] = b"Q\0\0\0\x0dROLLBACK\0";
    const TERMINATE: &[u8] = b"X\0\0\0\x04";
    let mut header = [0u8; 5];
    let mut have = 0;
    let mut status = false;
    let mut rolled_back = false;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let mut input = read.as_slice();
        while !input.is_empty() {
            if skip > 0 {
                let used = skip.min(input.len());
                if status {
                    let state = input[0];
                    status = false;
                    if state == b'I' {
                        return stream.write_all(TERMINATE).await.is_ok()
                            && stream.flush().await.is_ok();
                    }
                    if !matches!(state, b'T' | b'E') {
                        return false;
                    }
                    // More than one reply may be outstanding (a settle's Sync, a request
                    // queued behind the refused reply). `ROLLBACK` is sent once; later
                    // replies are read until the one that shows no transaction open.
                    if !rolled_back {
                        rolled_back = true;
                        if stream.write_all(ROLLBACK).await.is_err()
                            || stream.flush().await.is_err()
                        {
                            return false;
                        }
                    }
                }
                skip -= used;
                input = &input[used..];
                continue;
            }
            let used = (5 - have).min(input.len());
            header[have..have + used].copy_from_slice(&input[..used]);
            have += used;
            input = &input[used..];
            if have == 5 {
                have = 0;
                let length = u32::from_be_bytes([header[1], header[2], header[3], header[4]]);
                let Some(body) = (length as usize).checked_sub(4) else {
                    return false;
                };
                if header[0] == b'Z' && body != 1 {
                    return false;
                }
                status = header[0] == b'Z';
                skip = body;
            }
        }
        let Ok(count) = stream.read(&mut chunk).await else {
            return false;
        };
        if count == 0 {
            return false;
        }
        read = chunk[..count].to_vec();
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for LimitedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(self.stream()?).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.stream()?).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.stream.as_mut() {
            Some(stream) => Pin::new(stream).poll_shutdown(cx),
            None => Poll::Ready(Ok(())),
        }
    }
}

impl<S: TlsStream + Unpin + Send + 'static> TlsStream for LimitedStream<S> {
    fn channel_binding(&self) -> ChannelBinding {
        self.stream
            .as_ref()
            .map_or_else(ChannelBinding::none, TlsStream::channel_binding)
    }
}

#[derive(Clone)]
pub(crate) struct VerifiedTls {
    pub connector: native_tls::TlsConnector,
    pub wire: Arc<WireState>,
}

pub(crate) struct Handshake {
    verifier: postgres_native_tls::TlsConnector,
    wire: Arc<WireState>,
}

impl VerifiedTls {
    pub fn handshake(&self, domain: &str) -> Handshake {
        Handshake {
            verifier: postgres_native_tls::TlsConnector::new(self.connector.clone(), domain),
            wire: self.wire.clone(),
        }
    }
}

impl MakeTlsConnect<Socket> for VerifiedTls {
    type Stream = LimitedStream<postgres_native_tls::TlsStream<Socket>>;
    type TlsConnect = Handshake;
    type Error = native_tls::Error;

    fn make_tls_connect(&mut self, domain: &str) -> Result<Handshake, Self::Error> {
        Ok(self.handshake(domain))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> TlsConnect<S> for Handshake {
    type Stream = LimitedStream<postgres_native_tls::TlsStream<S>>;
    type Error = native_tls::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Stream, Self::Error>> + Send>>;

    fn connect(self, stream: S) -> Self::Future {
        Box::pin(async move {
            Ok(LimitedStream::new(
                self.verifier.connect(stream).await?,
                self.wire,
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_settings_follow_fragmented_parameter_status_updates() {
        let wire = WireState::default();
        let mut frames = FrameHeader::default();
        let mut report = |name: &str, value: &str| {
            let mut bytes = vec![b'S'];
            let length = 6 + name.len() + value.len();
            bytes.extend_from_slice(&(length as u32).to_be_bytes());
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(0);
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(0);
            for part in bytes.chunks(3) {
                frames.check(part, &wire).unwrap();
            }
        };
        report("server_version", "16.16 (Debian 16.16)");
        report("client_encoding", "UTF8");
        assert!(wire.editor_dialect().is_none());
        report("standard_conforming_strings", "on");
        report("application_name", &"x".repeat(4096));
        assert_eq!(wire.editor_dialect(), Some((16, true, "UTF8".into())));
        report("standard_conforming_strings", "off");
        assert_eq!(wire.editor_dialect(), Some((16, false, "UTF8".into())));
    }

    #[test]
    fn checks_fragmented_headers_before_reading_the_body() {
        let wire = WireState::default();
        let mut guard = FrameHeader::default();
        // Adjacent empty and nonempty messages, with header/body boundaries
        // fragmented differently from the application messages.
        for chunk in b"1\0\0\0\x04D\0\0\0\x08dataC\0\0\0\x0dROLLBACK\0Z\0\0\0\x05I".chunks(3) {
            guard.check(chunk, &wire).unwrap();
        }
        assert_eq!(wire.command.lock().unwrap().as_deref(), Some("ROLLBACK"));
        assert_eq!(wire.transaction.load(Ordering::Acquire), b'I');
        let length = (MAX_FRAME_BYTES as u32).to_be_bytes();
        guard.check(&[b'D', length[0], length[1]], &wire).unwrap();
        assert!(!wire.exceeded.load(Ordering::Acquire));
        assert!(guard.check(&length[2..], &wire).is_err());
        assert!(wire.exceeded.load(Ordering::Acquire));
    }
}
