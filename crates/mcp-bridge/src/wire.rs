use super::{
    CatalogTool, ChangeTool, Column, ComparisonTool, Describe, FlushReceipt, Notice, Pairing,
    QueryTool, RowTool, SqlTool, invalid,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{future::Future, io, time::Duration};
use tokio::time::timeout;

pub(crate) const MAX_FRAME: usize = 8192;
/// After authentication, one frame may carry submitted SQL or a bounded result:
/// at most 256 KiB of row JSON plus column descriptors and envelope.
pub(crate) const MAX_SESSION_FRAME: usize = 512 * 1024;
pub(crate) trait Socket: Sync {
    fn readable(&self) -> impl Future<Output = io::Result<()>> + Send;
    fn writable(&self) -> impl Future<Output = io::Result<()>> + Send;
    fn try_read(&self, b: &mut [u8]) -> io::Result<usize>;
    fn try_write(&self, b: &[u8]) -> io::Result<usize>;
}
macro_rules! socket_io {
    ($ty:ty) => {
        impl Socket for $ty {
            async fn readable(&self) -> io::Result<()> {
                self.readable().await
            }
            async fn writable(&self) -> io::Result<()> {
                self.writable().await
            }
            fn try_read(&self, b: &mut [u8]) -> io::Result<usize> {
                self.try_read(b)
            }
            fn try_write(&self, b: &[u8]) -> io::Result<usize> {
                self.try_write(b)
            }
        }
    };
}
socket_io!(super::local::ServerSocket);
#[cfg(windows)]
socket_io!(super::local::ClientSocket);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Hello {
    pub label: String,
    pub key: String,
    pub nonce: String,
    pub client: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Offer {
    pub session: String,
    pub host_key: String,
    pub challenge: String,
    pub signature: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proof {
    pub bridge: String,
    pub client: Option<String>,
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Assistant(super::AssistantTool),
    Catalog(CatalogTool),
    Describe(Describe),
    Comparison(ComparisonTool),
    Row(RowTool),
    Flushed(FlushReceipt),
    RowFlushed(String),
    Query(QueryTool),
    Change(ChangeTool),
    Sql(SqlTool),
    /// Create, or reuse, this unpaired session's single pending pairing request.
    Pair,
    Denied,
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Reply {
    Assistant(Box<serde_json::value::RawValue>),
    Catalog(Box<serde_json::value::RawValue>),
    Opened(Pairing),
    Denied(String),
    Retired(String),
    Columns(Vec<Column>),
    Comparison(Box<serde_json::value::RawValue>),
    Row(Box<serde_json::value::RawValue>),
    RowRecorded,
    Query(Box<serde_json::value::RawValue>),
    Change(Box<serde_json::value::RawValue>),
    Sql(Box<serde_json::value::RawValue>),
    /// The session's pairing request is pending. No code exists yet.
    PairingPending,
    /// Sent unsolicited, and only after PairingPending while the bridge sends nothing.
    Notice(Notice),
}

pub(crate) fn encode_within(value: &impl Serialize, max: usize) -> io::Result<Vec<u8>> {
    let payload = serde_json::to_vec(value).map_err(|_| invalid())?;
    if payload.len() > max {
        return Err(invalid());
    }
    let mut bytes = Vec::with_capacity(4 + payload.len());
    bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    bytes.extend(payload);
    Ok(bytes)
}
pub(crate) async fn write(socket: &impl Socket, value: &impl Serialize) -> io::Result<()> {
    write_within(socket, value, MAX_FRAME).await
}
pub(crate) async fn write_within(
    socket: &impl Socket,
    value: &impl Serialize,
    max: usize,
) -> io::Result<()> {
    let bytes = encode_within(value, max)?;
    timeout(Duration::from_secs(5), async {
        let mut remaining = &bytes[..];
        while !remaining.is_empty() {
            socket.writable().await?;
            match socket.try_write(remaining) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => remaining = &remaining[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    })
    .await?
}
async fn exact(socket: &impl Socket, mut b: &mut [u8]) -> io::Result<()> {
    while !b.is_empty() {
        socket.readable().await?;
        match socket.try_read(b) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => b = &mut b[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
pub(crate) async fn next_byte(socket: &impl Socket) -> io::Result<()> {
    exact(socket, &mut [0u8; 1]).await
}
pub(crate) async fn recv<T: DeserializeOwned>(socket: &impl Socket) -> io::Result<T> {
    recv_within(socket, MAX_FRAME).await
}
pub(crate) async fn recv_within<T: DeserializeOwned>(
    socket: &impl Socket,
    max: usize,
) -> io::Result<T> {
    let mut header = [0; 4];
    exact(socket, &mut header).await?;
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > max {
        return Err(invalid());
    }
    let mut bytes = vec![0; len];
    timeout(Duration::from_secs(5), exact(socket, &mut bytes)).await??;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}
