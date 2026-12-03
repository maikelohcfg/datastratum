//! Per-connection SSH routes for saved database profiles.
//!
//! A [`Route`] opens one private OpenSSH stdio channel (`ssh -W`) to the
//! profile's logical database endpoint for every database connection. Drivers
//! that accept a caller-supplied stream use the [`Channel`] directly. Drivers
//! that can only dial TCP use an owned [`Forward`]: a loopback listener that
//! admits sockets belonging to this process only and gives each one its own
//! channel. Nothing here retries or replays traffic. When a channel ends, the
//! database connection it carried ends with it.
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    process::{Child, ChildStdin, ChildStdout},
};

mod forward;
pub use forward::{Forward, ForwardStats, live_forwards};

pub trait Route: Send + Sync {
    /// Open a new private channel to the route's single database endpoint.
    fn open(&self) -> io::Result<Channel>;

    /// Prove that this IPv4 loopback client/server socket pair belongs to
    /// the still-owned process `pid` before granting it one stdio channel.
    fn owns_utility_socket(&self, pid: u32, client_port: u16, server_port: u16) -> bool;

    /// A loopback forward admits only sockets held by this process.
    fn owns_local_socket(&self, client_port: u16, server_port: u16) -> bool {
        self.owns_utility_socket(std::process::id(), client_port, server_port)
    }
}

/// One OpenSSH child whose standard streams carry one database connection.
/// Dropping the channel kills the child if it is still running.
pub struct Channel {
    pub io: tokio::io::Join<ChildStdout, ChildStdin>,
    pub child: Child,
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

impl AsyncRead for Channel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for Channel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
