use super::{
    Broker, Denial, FlushReceipt, MAX_SESSION_FRAME, QueryTool, Reply, Request, Socket, SqlTool,
    encode_within, write_within,
};
use serde_json::value::RawValue;
use std::{io, time::Duration};
use tokio::time::timeout;

// Fetch may reverify the native connection and role for up to 20 seconds.
// Leave time for the desktop to check authority and record the disclosure.
pub(crate) const SQL_RESULT_FETCH_SECONDS: u64 = 25;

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
    fn assistant(&mut self, text: &str, frame: fn(Box<RawValue>) -> Reply) -> bool {
        text.len() <= super::MAX_ASSISTANT_RESPONSE
            && text.starts_with('{')
            && text.ends_with('}')
            && RawValue::from_string(text.to_owned())
                .is_ok_and(|raw| self.send(&frame(raw), super::MAX_ASSISTANT_RESPONSE + 64))
    }
    fn send(&mut self, frame: &Reply, max: usize) -> bool {
        if self.started {
            return false;
        }
        let Ok(bytes) = encode_within(frame, max) else {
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
        Request::Sql(sql) => return deliver_sql(socket, broker, session, sql).await,
        request => request,
    };
    let mut handoff = Handoff {
        socket,
        started: false,
        complete: false,
    };
    let limit = if matches!(
        request,
        Request::Assistant(_) | Request::Comparison(_) | Request::Query(QueryTool::Open { .. })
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
            Request::Assistant(request) if request.valid() => {
                socket
                    .writable()
                    .await
                    .map_err(|_| Denial::new("connection_closed"))?;
                broker
                    .assistant(session, request, &mut |text| {
                        handoff.assistant(text, Reply::Assistant)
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
                        handoff.assistant(text, Reply::Catalog)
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
                    FlushReceipt::Sql(result) => broker.sql_flushed(session, &result)?,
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

/// SQL results exceed one nonblocking socket write. The desktop commits the
/// disclosure under its authority lock by marking the result dispatched, then
/// this frame is written in full. A failed or partial write aborts the
/// connection and leaves the desktop record "dispatched" (uncertain) until a
/// STDIO receipt confirms it.
async fn deliver_sql(
    socket: &impl Socket,
    broker: &impl Broker,
    session: &str,
    request: SqlTool,
) -> io::Result<Option<Denial>> {
    if !request.valid() {
        broker.denied(session);
        return Ok(Some(Denial::new("permission_denied")));
    }
    let limit = match request {
        SqlTool::Execute { .. } | SqlTool::Explain { .. } => 75,
        SqlTool::Result { .. } => SQL_RESULT_FETCH_SECONDS,
        SqlTool::Discover | SqlTool::DiscoverPage { .. } => 15,
    };
    let payload = match timeout(Duration::from_secs(limit), broker.sql(session, request)).await {
        Ok(Ok(payload)) => payload,
        Ok(Err(denial)) => return Ok(Some(denial)),
        Err(_) => return Ok(Some(Denial::new("request_timeout"))),
    };
    let frame = (payload.len() <= MAX_SESSION_FRAME - 64
        && payload.starts_with('{')
        && payload.ends_with('}'))
    .then(|| RawValue::from_string(payload).ok())
    .flatten()
    .map(Reply::Sql);
    let Some(frame) = frame else {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "incomplete_delivery",
        ));
    };
    write_within(socket, &frame, MAX_SESSION_FRAME)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::ConnectionAborted, "incomplete_delivery"))?;
    Ok(None)
}
