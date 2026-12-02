use super::{Broker, Denial, FlushReceipt, QueryTool, Reply, Request, Socket, encode};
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
    fn json(&mut self, text: &str, frame: fn(Box<RawValue>) -> Reply) -> bool {
        if text.len() > 4096 || !text.starts_with('{') || !text.ends_with('}') {
            return false;
        }
        RawValue::from_string(text.to_owned())
            .is_ok_and(|raw| self.send(&frame(raw), super::MAX_FRAME + 4))
    }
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
    let request = match request {
        Request::RowFlushed(grant) => Request::Flushed(FlushReceipt::Row(grant)),
        request => request,
    };
    let mut handoff = Handoff {
        socket,
        started: false,
        complete: false,
    };
    let limit = if matches!(
        request,
        Request::Comparison(_) | Request::Query(QueryTool::Open { .. })
    ) {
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
                        handoff.json(text, Reply::Comparison)
                    })
                    .await
            }
            Request::Catalog(request) if request.valid() => {
                socket
                    .writable()
                    .await
                    .map_err(|_| Denial::new("connection_closed"))?;
                broker
                    .catalog(session, request, &mut |text| {
                        handoff.json(text, Reply::Catalog)
                    })
                    .await
            }
            Request::Row(request) if request.valid() => {
                socket
                    .writable()
                    .await
                    .map_err(|_| Denial::new("connection_closed"))?;
                broker
                    .row(session, request, &mut |text| handoff.json(text, Reply::Row))
                    .await
            }
            Request::Change(request) if request.valid() => {
                socket
                    .writable()
                    .await
                    .map_err(|_| Denial::new("connection_closed"))?;
                broker
                    .change(session, request, &mut |text| {
                        handoff.json(text, Reply::Change)
                    })
                    .await
            }
            Request::Query(request) if request.valid() => {
                socket
                    .writable()
                    .await
                    .map_err(|_| Denial::new("connection_closed"))?;
                broker
                    .query(session, request, &mut |text| {
                        handoff.json(text, Reply::Query)
                    })
                    .await
            }
            Request::Flushed(receipt) if receipt.valid() => {
                match receipt {
                    FlushReceipt::Row(grant) => broker.row_flushed(session, &grant)?,
                    FlushReceipt::Estimate(grant) => {
                        broker.query_flushed(session, &grant, false)?
                    }
                    FlushReceipt::Editor(grant) => broker.query_flushed(session, &grant, true)?,
                }
                socket
                    .writable()
                    .await
                    .map_err(|_| Denial::new("connection_closed"))?;
                if handoff.send(&Reply::RowRecorded, 128) {
                    Ok(())
                } else {
                    Err(Denial::new("delivery_failed"))
                }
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
