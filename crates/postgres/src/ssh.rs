//! Per-connection streams to a PostgreSQL endpoint through its pinned bastion.
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, ReadBuf},
    process::Child,
};

pub trait Route: Send + Sync {
    fn open(&self) -> io::Result<Channel>;

    /// Prove that this IPv4 loopback client/server socket pair belongs to
    /// the still-owned pg_dump child before granting its one stdio channel.
    fn owns_utility_socket(&self, pid: u32, client_port: u16, server_port: u16) -> bool;
}

pub struct Channel {
    pub(crate) io: tokio::io::Join<tokio::process::ChildStdout, tokio::process::ChildStdin>,
    pub(crate) child: Child,
}
impl Channel {
    pub fn from_child(mut child: Child) -> io::Result<Self> {
        let read = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing SSH stdout"))?;
        let write = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Missing SSH stdin"))?;
        Ok(Self {
            io: tokio::io::join(read, write),
            child,
        })
    }
}
// Keep the SSH output pipe open while tokio-postgres owns its cancel transport.
// When the TLS stream drops, stdin closes. OpenSSH can then finish forwarding
// the cancel packet and the remote EOF before its process is reaped.
struct CancelOutput(Arc<Mutex<tokio::process::ChildStdout>>);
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
impl Channel {
    pub(crate) async fn cancel(
        mut self,
        token: &tokio_postgres::CancelToken,
        tls: super::transport::Handshake,
    ) -> Result<(), super::Error> {
        let (read, write) = self.io.into_inner();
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
        if self.child.wait().await.is_ok_and(|s| s.success()) {
            Ok(())
        } else {
            Err(super::Error::OutcomeUnknown)
        }
    }
}
