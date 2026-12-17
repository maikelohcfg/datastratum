//! One MCP session served inside the desktop, for an assistant trusted through the
//! loopback endpoint (ADR 0027). It runs the same handler as the STDIO server, over an
//! in-process transport, and reaches the desktop through a trusted `Link`.
//!
//! Each response goes to the request that waits for it, matched by JSON-RPC id. The
//! transport's `send` completes only once the caller reports the response delivered,
//! so a delivery receipt is confirmed no earlier than for STDIO. Notifications and
//! requests from the server are dropped: the endpoint opens no server-to-client stream.
use super::{Bridge, State, receipt};
use crate::Link;
use rmcp::{
    RoleServer, ServiceExt,
    model::{ClientNotification, JsonRpcMessage, RequestId},
    service::{RxJsonRpcMessage, TxJsonRpcMessage},
    transport::Transport,
};
use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{Arc, Mutex as Plain},
};
use tokio::sync::{Mutex, mpsc, oneshot};

/// A response for the endpoint to send. Report on `delivered` whether it was handed
/// to the client's connection; dropping it counts as not delivered.
pub struct Reply {
    pub body: String,
    pub delivered: oneshot::Sender<bool>,
}

/// Requests by JSON-RPC ID. MCP forbids using an ID twice in a session; refusing it
/// here keeps a late answer from reaching another request.
#[derive(Default)]
struct Requests {
    /// The callers of unanswered requests. A caller that went away leaves `None`.
    unanswered: HashMap<String, Option<oneshot::Sender<Reply>>>,
    /// The latest cancelled requests. The handler usually never answers them.
    cancelled: VecDeque<String>,
}
impl Requests {
    fn answered(&mut self, id: &str) -> Option<oneshot::Sender<Reply>> {
        self.unanswered.remove(id).flatten()
    }
    fn cancel(&mut self, id: String) {
        if self.unanswered.remove(&id).is_none() {
            return;
        }
        self.cancelled.push_back(id);
        if self.cancelled.len() > MAX_UNANSWERED {
            self.cancelled.pop_front();
        }
    }
    fn taken(&self, id: &str) -> bool {
        self.unanswered.contains_key(id) || self.cancelled.iter().any(|c| c == id)
    }
}
type Waiting = Arc<Plain<Requests>>;

/// Unanswered requests of one session, including those whose caller went away.
const MAX_UNANSWERED: usize = 1024;

fn key(id: &RequestId) -> String {
    serde_json::to_string(id).unwrap_or_default()
}

fn error(id: Option<&RequestId>, code: i64, message: &str) -> Reply {
    let id = id.map_or(serde_json::Value::Null, |i| {
        serde_json::to_value(i).unwrap_or_default()
    });
    let body = serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
        .to_string();
    Reply {
        body,
        delivered: oneshot::channel().0,
    }
}

struct InProcess {
    incoming: mpsc::Receiver<RxJsonRpcMessage<RoleServer>>,
    waiting: Waiting,
}

impl Transport<RoleServer> for InProcess {
    type Error = io::Error;
    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleServer>,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let answer = match &item {
            JsonRpcMessage::Response(r) => Some(Some(key(&r.id))),
            JsonRpcMessage::Error(e) => Some(e.id.as_ref().map(key)),
            _ => None,
        };
        let waiter = answer.as_ref().map(|id| {
            id.as_ref().and_then(|id| {
                self.waiting
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .answered(id)
            })
        });
        let body = serde_json::to_string(&item);
        async move {
            // Server notifications and requests have no stream to go to.
            let Some(waiter) = waiter else {
                return Ok(());
            };
            // A response whose caller stopped waiting was not delivered, so its
            // receipt is never confirmed.
            let Some(waiter) = waiter else {
                return Err(io::ErrorKind::BrokenPipe.into());
            };
            let body = body.map_err(io::Error::other)?;
            let (delivered, ack) = oneshot::channel();
            if waiter.send(Reply { body, delivered }).is_err() {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            match ack.await {
                Ok(true) => Ok(()),
                _ => Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
    }
    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleServer>> {
        self.incoming.recv().await
    }
    async fn close(&mut self) -> io::Result<()> {
        self.incoming.close();
        Ok(())
    }
}

/// Forgets a request's waiter, but not its ID, if its caller stops waiting.
struct Pending<'a>(&'a Waiting, String);
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if let Some(waiter) = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unanswered
            .get_mut(&self.1)
        {
            *waiter = None;
        }
    }
}

pub struct Session {
    input: mpsc::Sender<RxJsonRpcMessage<RoleServer>>,
    waiting: Waiting,
    state: Arc<Mutex<State>>,
    task: tokio::task::JoinHandle<()>,
}

impl Session {
    /// The desktop link closed or a delivery failed: every later tool call of this
    /// session is refused with `invalid_session`. False while a call still runs.
    pub fn finished(&self) -> bool {
        self.state
            .try_lock()
            .is_ok_and(|state| matches!(*state, State::Closed))
    }

    /// Start the handler. It reaches the desktop through `link` on its first tool call.
    pub fn start(link: Link) -> Self {
        let (input, incoming) = mpsc::channel(16);
        let waiting = Waiting::default();
        let state = Arc::new(Mutex::new(State::New));
        let bridge = Bridge {
            link,
            state: state.clone(),
            calls: tokio::sync::Semaphore::new(1),
            label: std::sync::OnceLock::new(),
        };
        let transport = receipt::Output {
            transport: InProcess {
                incoming,
                waiting: waiting.clone(),
            },
            state: state.clone(),
        };
        let task = tokio::spawn(async move {
            if let Ok(service) = bridge.serve(transport).await {
                let _ = service.waiting().await;
            }
        });
        Self {
            input,
            waiting,
            state,
            task,
        }
    }

    /// Pass one JSON-RPC message. A request returns its response; a notification or a
    /// response returns nothing. Dropping the returned future stops waiting.
    pub async fn handle(&self, message: &str) -> Option<Reply> {
        let Ok(parsed) = serde_json::from_str::<RxJsonRpcMessage<RoleServer>>(message) else {
            return Some(error(None, -32700, "parse_error"));
        };
        let JsonRpcMessage::Request(request) = &parsed else {
            let cancelled = match &parsed {
                JsonRpcMessage::Notification(n) => match &n.notification {
                    ClientNotification::CancelledNotification(c) => c.params.request_id.clone(),
                    _ => None,
                },
                _ => None,
            };
            let _ = self.input.send(parsed).await;
            // Nobody waits for a cancelled request any more.
            if let Some(id) = cancelled {
                self.waiting
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .cancel(key(&id));
            }
            return None;
        };
        let id = request.id.clone();
        let (tx, rx) = oneshot::channel();
        {
            let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            if waiting.taken(&key(&id)) {
                return Some(error(Some(&id), -32600, "duplicate_request_id"));
            }
            if waiting.unanswered.len() >= MAX_UNANSWERED {
                return Some(error(Some(&id), -32600, "too_many_requests"));
            }
            waiting.unanswered.insert(key(&id), Some(tx));
        }
        let _pending = Pending(&self.waiting, key(&id));
        if self.input.send(parsed).await.is_err() {
            return Some(error(Some(&id), -32001, "session_ended"));
        }
        Some(rx.await.unwrap_or_else(|_| {
            let ended = self.task.is_finished();
            let why = if ended {
                "session_ended"
            } else {
                "no_response"
            };
            error(Some(&id), -32001, why)
        }))
    }
}

impl Drop for Session {
    /// Ends the handler and its desktop link, as when a STDIO client exits: the
    /// desktop retires the session's grants and drops its running work.
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::link::tests::{Desk, fixture};

    async fn ask(session: &Session, message: &str) -> serde_json::Value {
        let reply = session.handle(message).await.unwrap();
        let _ = reply.delivered.send(true);
        serde_json::from_str(&reply.body).unwrap()
    }

    #[tokio::test]
    async fn a_session_serves_the_same_tools_and_reaches_the_desktop_only_through_its_family() {
        let desk = Arc::new(Desk::default());
        let session = Session::start(Link::trusted(desk.clone(), fixture()).unwrap());
        let init = ask(
            &session,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Codex","version":"1"}}}"#,
        )
        .await;
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["serverInfo"]["name"], "datastratum-mcp");
        assert!(
            session
                .handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .await
                .is_none()
        );
        let tools = ask(
            &session,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        )
        .await;
        assert!(tools["result"]["tools"].as_array().unwrap().len() > 5);
        // Starting the conversation and listing tools contact nobody.
        assert!(desk.trusted.lock().unwrap().is_empty());
        let context = ask(
            &session,
            r#"{"jsonrpc":"2.0","id":"c","method":"tools/call","params":{"name":"get_session_context","arguments":{}}}"#,
        )
        .await;
        assert_eq!(context["id"], "c");
        assert!(context.get("result").is_some(), "{context}");
        assert_eq!(
            *desk.trusted.lock().unwrap(),
            [("Codex".to_owned(), "family-1".to_owned())]
        );
        assert_eq!(*desk.opened.lock().unwrap(), 0);
        // Ending the session closes its desktop link, as when a STDIO client exits.
        drop(session);
        for _ in 0..100 {
            if !desk.closed.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(desk.closed.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn malformed_and_duplicate_requests_are_answered_without_the_handler() {
        let desk = Arc::new(Desk::default());
        let session = Session::start(Link::trusted(desk, fixture()).unwrap());
        let bad = ask(&session, "{").await;
        assert_eq!(bad["error"]["code"], -32700);
        assert!(
            session
                .handle(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":9}}"#)
                .await
                .is_none()
        );
    }

    /// A caller that went away leaves its request running. Its ID stays taken until the
    /// answer arrives, which then goes nowhere, not to a later request.
    #[tokio::test]
    async fn an_abandoned_request_keeps_its_id_until_answered() {
        let (input, incoming) = mpsc::channel(8);
        let waiting = Waiting::default();
        let session = Session {
            input,
            waiting: waiting.clone(),
            state: Arc::new(Mutex::new(State::New)),
            task: tokio::spawn(std::future::pending()),
        };
        let mut transport = InProcess { incoming, waiting };
        let list = r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#;
        let short = std::time::Duration::from_millis(20);
        assert!(
            tokio::time::timeout(short, session.handle(list))
                .await
                .is_err()
        );
        let again = session.handle(list).await.unwrap();
        assert!(again.body.contains("duplicate_request_id"));
        let answer: TxJsonRpcMessage<RoleServer> =
            serde_json::from_value(serde_json::json!({"jsonrpc":"2.0","id":5,"result":{}}))
                .unwrap();
        assert!(transport.send(answer).await.is_err());
        // Answered: the ID waits for its own answer again.
        let waits = session.handle(list);
        // A cancelled request gets no answer from the handler. Its caller stops waiting.
        // It no longer counts as unanswered, but its ID stays refused.
        let cancel = async {
            tokio::time::sleep(short).await;
            let gone =
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":5}}"#;
            session.handle(gone).await
        };
        let (reply, none) = tokio::join!(waits, cancel);
        assert!(reply.unwrap().body.contains("no_response") && none.is_none());
        assert!(session.waiting.lock().unwrap().unanswered.is_empty());
        let again = session.handle(list).await.unwrap();
        assert!(again.body.contains("duplicate_request_id"));
    }

    #[tokio::test]
    async fn a_response_is_sent_only_once_delivered() {
        for delivered in [true, false] {
            let waiting = Waiting::default();
            let (_input, incoming) = mpsc::channel(1);
            let mut transport = InProcess {
                incoming,
                waiting: waiting.clone(),
            };
            let (tx, rx) = oneshot::channel();
            waiting
                .lock()
                .unwrap()
                .unanswered
                .insert("5".into(), Some(tx));
            let message: TxJsonRpcMessage<RoleServer> =
                serde_json::from_value(serde_json::json!({"jsonrpc":"2.0","id":5,"result":{}}))
                    .unwrap();
            let sent = tokio::spawn(transport.send(message));
            let reply = rx.await.unwrap();
            assert!(reply.body.contains("\"id\":5"));
            // Not sent while the endpoint has not reported the delivery.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            assert!(!sent.is_finished());
            reply.delivered.send(delivered).unwrap();
            assert_eq!(sent.await.unwrap().is_ok(), delivered);
        }
    }

    #[tokio::test]
    async fn a_response_nobody_waits_for_is_not_delivered() {
        let (_input, incoming) = mpsc::channel(1);
        let mut transport = InProcess {
            incoming,
            waiting: Waiting::default(),
        };
        let response: TxJsonRpcMessage<RoleServer> =
            serde_json::from_value(serde_json::json!({"jsonrpc":"2.0","id":7,"result":{}}))
                .unwrap();
        assert!(transport.send(response).await.is_err());
        let notice: TxJsonRpcMessage<RoleServer> = serde_json::from_value(
            serde_json::json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"}),
        )
        .unwrap();
        assert!(transport.send(notice).await.is_ok());
    }

    /// ADR 0027 rule 4 and the receipts: a released result is confirmed only when the
    /// endpoint reports its response delivered. A failed delivery confirms nothing and,
    /// as a failed STDIO flush, ends the session's desktop link, so its grants retire.
    #[tokio::test]
    async fn a_released_result_is_confirmed_only_after_delivery() {
        let desk = Arc::new(Desk::default());
        let session = Session::start(Link::trusted(desk.clone(), fixture()).unwrap());
        ask(
            &session,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Codex","version":"1"}}}"#,
        )
        .await;
        for (n, delivered) in [(2, true), (3, false)] {
            let result = format!("00000000-0000-4000-8000-00000000000{n}");
            let call = serde_json::json!({"jsonrpc":"2.0","id":n,"method":"tools/call",
                "params":{"name":"get_query_result","arguments":{"result":result}}});
            let reply = session.handle(&call.to_string()).await.unwrap();
            assert!(reply.body.contains(&result), "{}", reply.body);
            // Nothing is confirmed while the response is on its way.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            assert!(!desk.flushed.lock().unwrap().contains(&result));
            reply.delivered.send(delivered).unwrap();
            let mut confirmed = false;
            for _ in 0..100 {
                confirmed = desk.flushed.lock().unwrap().contains(&result);
                if confirmed {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            assert_eq!(confirmed, delivered, "{result}");
        }
        for _ in 0..100 {
            if !desk.closed.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(desk.closed.lock().unwrap().len(), 1);
        assert_eq!(desk.flushed.lock().unwrap().len(), 1);
        // The session can do nothing more, and says so to the endpoint.
        let refused = ask(
            &session,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_session_context","arguments":{}}}"#,
        )
        .await;
        assert!(refused.to_string().contains("invalid_session"), "{refused}");
        assert!(session.finished());
    }
}
