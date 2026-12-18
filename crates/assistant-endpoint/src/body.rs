//! Response bodies that can report their delivery. The MCP server confirms a one-use
//! result only once its response was handed to the client's connection (ADR 0027).
use hyper::body::{Body as HttpBody, Bytes, Frame, SizeHint};
use std::{
    convert::Infallible,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::sync::oneshot;

pub(crate) struct Body {
    data: Option<Bytes>,
    length: u64,
    delivered: Option<oneshot::Sender<bool>>,
}

impl Body {
    pub fn new(data: Bytes) -> Self {
        Self::reporting(data, None)
    }
    /// `delivered` receives true once hyper has taken the whole body for the
    /// connection, and false if the body is dropped before that.
    pub fn reporting(data: Bytes, delivered: Option<oneshot::Sender<bool>>) -> Self {
        Self {
            length: data.len() as u64,
            data: (!data.is_empty()).then_some(data),
            delivered,
        }
    }
    fn report(&mut self, delivered: bool) {
        if let Some(tx) = self.delivered.take() {
            let _ = tx.send(delivered);
        }
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let frame = self.data.take().map(|d| Ok(Frame::data(d)));
        self.report(true);
        Poll::Ready(frame)
    }
    fn is_end_stream(&self) -> bool {
        self.data.is_none()
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.length)
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        self.report(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[tokio::test]
    async fn delivery_is_reported_when_taken_and_refused_when_dropped() {
        let (tx, rx) = oneshot::channel();
        let body = Body::reporting(Bytes::from_static(b"{}"), Some(tx));
        assert_eq!(body.collect().await.unwrap().to_bytes(), "{}");
        assert_eq!(rx.await, Ok(true));
        let (tx, rx) = oneshot::channel();
        drop(Body::reporting(Bytes::from_static(b"{}"), Some(tx)));
        assert_eq!(rx.await, Ok(false));
    }
}
