use futures_util::io::{AsyncRead, AsyncWrite};
use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

// Cap bytes *before* the TDS codec can assemble variable-size rows. This caps
// discarded results as well as retained pages and includes encrypted framing.
#[derive(Clone)]
pub(super) struct Budget {
    remaining: Arc<AtomicUsize>,
    exceeded: Arc<AtomicBool>,
}
impl Budget {
    pub fn new(bytes: usize) -> Self {
        Self {
            remaining: Arc::new(AtomicUsize::new(bytes)),
            exceeded: Arc::new(AtomicBool::new(false)),
        }
    }
    pub fn reset(&self, bytes: usize) {
        self.remaining.store(bytes, Ordering::Relaxed);
        self.exceeded.store(false, Ordering::Relaxed);
    }
    pub fn exceeded(&self) -> bool {
        self.exceeded.load(Ordering::Relaxed)
    }
}
pub(super) struct Wire {
    stream: Compat<TcpStream>,
    budget: Budget,
}
impl Wire {
    pub fn new(tcp: TcpStream, budget: Budget) -> Self {
        Self {
            stream: tcp.compat_write(),
            budget,
        }
    }
}
impl AsyncRead for Wire {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let max = buf.len().min(self.budget.remaining.load(Ordering::Relaxed));
        if max == 0 {
            self.budget.exceeded.store(true, Ordering::Relaxed);
            return Poll::Ready(Err(io::Error::other("TDS response limit")));
        }
        match Pin::new(&mut self.stream).poll_read(cx, &mut buf[..max]) {
            Poll::Ready(Ok(n)) => {
                self.budget.remaining.fetch_sub(n, Ordering::Relaxed);
                Poll::Ready(Ok(n))
            }
            other => other,
        }
    }
}
impl AsyncWrite for Wire {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        b: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, b)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_close(cx)
    }
}
