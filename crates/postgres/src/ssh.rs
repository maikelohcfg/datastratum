//! Per-connection streams to a PostgreSQL endpoint through its pinned bastion.
//! The shared route and channel live in `datastratum-ssh`; PostgreSQL adds its
//! cancellation exchange here.
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, ReadBuf};

pub use datastratum_ssh::{Channel, Route};

// Keep the SSH output pipe open while tokio-postgres owns its cancel transport.
// When the TLS stream drops, stdin closes. OpenSSH can then finish forwarding
// the cancel packet and the remote EOF before its process is reaped.
pub(crate) struct CancelOutput(Arc<Mutex<tokio::process::ChildStdout>>);
impl AsyncRead for CancelOutput {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut stdout = self.0.lock().expect("cancel SSH stdout");
        Pin::new(&mut *stdout).poll_read(cx, buf)
    }
}
pub(crate) async fn cancel<T>(
    channel: Channel,
    token: &tokio_postgres::CancelToken,
    tls: T,
) -> Result<(), super::Error>
where
    T: tokio_postgres::tls::TlsConnect<tokio::io::Join<CancelOutput, tokio::process::ChildStdin>>,
{
    let Channel { io, mut child } = channel;
    let (read, write) = io.into_inner();
    let output = Arc::new(Mutex::new(read));
    let stream = tokio::io::join(CancelOutput(output.clone()), write);
    token
        .cancel_query_raw(stream, tls)
        .await
        .map_err(|_| super::Error::OutcomeUnknown)?;
    let mut read = CancelOutput(output);
    tokio::io::copy(&mut read, &mut tokio::io::sink())
        .await
        .map_err(|_| super::Error::OutcomeUnknown)?;
    if child.wait().await.is_ok_and(|s| s.success()) {
        Ok(())
    } else {
        Err(super::Error::OutcomeUnknown)
    }
}
