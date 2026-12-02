use super::{Broker, Denial, Reply, Request, Socket, encode};
use serde_json::value::RawValue;
use std::{io, time::Duration};
use tokio::time::timeout;

// The broker calls this synchronously under its final authority locks. A partially written
// frame invalidates the connection, even if the handler later returns success or times out.
struct Handoff<'a, S> {
    socket: &'a S,
    started: bool,
    complete: bool,
}
impl<S: Socket> Handoff<'_, S> {
    fn send(&mut self, frame: &Reply, max: usize) -> bool {
        if self.started {
            return false;
        }
        let Ok(bytes) = encode(frame) else {
            return false;
        };
        if bytes.len() > max {
            return false;
        }
        if let Ok(n) = self.socket.try_write(&bytes) {
            self.started = n > 0;
            self.complete = n == bytes.len();
        }
        self.complete
    }
}

pub(super) async fn publish(
    socket: &impl Socket,
    broker: &impl Broker,
    session: &str,
    request: Request,
) -> io::Result<Option<Denial>> {
    let mut handoff = Handoff {
        socket,
        started: false,
        complete: false,
    };
    let limit = if matches!(request, Request::Comparison(_)) {
        60
    } else {
        15
    };
    let operation = async {
        match request {
            Request::Describe(request) if request.valid() => {
                let pending = broker.describe(session, request).await?;
                socket
                    .writable()
                    .await
                    .map_err(|_| Denial::new("connection_closed"))?;
                broker
                    .deliver(session, pending, &mut |cols| {
                        cols.len() <= 3 && handoff.send(&Reply::Columns(cols.to_vec()), 4096)
                    })
                    .await
            }
            Request::Comparison(request) if request.valid() => {
                socket
                    .writable()
                    .await
                    .map_err(|_| Denial::new("connection_closed"))?;
                broker
                    .comparison(session, request, &mut |text| {
                        if text.len() > 4096 || !text.starts_with('{') || !text.ends_with('}') {
                            return false;
                        }
                        let Ok(raw) = RawValue::from_string(text.to_owned()) else {
                            return false;
                        };
                        handoff.send(&Reply::Comparison(raw), super::MAX_FRAME + 4)
                    })
                    .await
            }
            _ => {
                broker.denied(session);
                Err(Denial::new("permission_denied"))
            }
        }
    };
    let result = timeout(Duration::from_secs(limit), operation)
        .await
        .unwrap_or_else(|_| Err(Denial::new("request_timeout")));
    if handoff.started {
        if !handoff.complete || result.is_err() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "incomplete_delivery",
            ));
        }
        Ok(None)
    } else {
        Ok(Some(
            result
                .err()
                .unwrap_or_else(|| Denial::new("delivery_failed")),
        ))
    }
}
