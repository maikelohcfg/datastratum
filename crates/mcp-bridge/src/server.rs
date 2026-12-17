use crate::{Challenge, Client, Endpoint, Link, Notice, Pairing};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, ReadBuf},
    sync::Mutex,
};
const EXTENSION: &str = "io.datastratum/pairing";

// The SDK's newline transport accepts arbitrary line lengths. Bound each logical message
// before its decoder's read_until allocation, including incomplete lines from stalled clients.
struct LimitedInput<R> {
    read: R,
    line: usize,
}
impl<R: AsyncRead + Unpin> AsyncRead for LimitedInput<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        b: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let start = b.filled().len();
        let result = Pin::new(&mut self.read).poll_read(cx, b);
        if let Poll::Ready(Ok(())) = result {
            for &byte in &b.filled()[start..] {
                if byte == b'\n' {
                    self.line = 0;
                } else {
                    self.line += 1;
                    if self.line > 64 * 1024 {
                        return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
                    }
                }
            }
        }
        result
    }
}
struct Bridge {
    link: Link,
    state: std::sync::Arc<Mutex<State>>,
    calls: tokio::sync::Semaphore,
    label: std::sync::OnceLock<String>,
}
/// Starting an MCP conversation never contacts the operator. The desktop link
/// opens on the first tool call; a pairing request exists only after a
/// protected call or request_access, and its code only after the operator
/// chooses Review request in DataStratum.
enum State {
    New,
    /// Initialized without a desktop link. Holds the client's label.
    Idle(String),
    /// A signing client received its challenge and has not proved its key yet.
    Challenge(Challenge),
    /// Authenticated to the desktop, with no authorization and no request.
    Unpaired(Client),
    /// A pairing request is pending. A watcher task owns the desktop link.
    Pending,
    Ready(Client),
    /// The operator rejected this process. It never asks again.
    Rejected,
    Closed,
}
enum Access {
    Ready,
    NotRequested,
    Pending,
    Rejected,
    Unavailable,
    ProofRequired,
    Refused(String),
    Closed,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfferedKey {
    #[serde(rename = "publicKey")]
    key: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientProof {
    signature: String,
}
fn recovery(code: &str) -> &'static str {
    match code {
        "application_not_running" | "session_ended" => {
            "Open DataStratum and reconnect this MCP client. Check the desktop for any pending requests before resubmitting."
        }
        "unverified_peer" | "pairing_window_unavailable" | "invalid_session" => {
            "Reconnect the client and complete pairing with the running DataStratum desktop."
        }
        "client_paused" => {
            "Wait for the operator to resume this assistant in DataStratum. Refresh get_session_context before continuing. Do not replay earlier work."
        }
        "approval_wrong_window" => {
            "The operator must share both comparison targets from the same DataStratum window to review them together."
        }
        "object_required" => {
            "Pass the complete object reference returned by list_objects, including namespace, name and kind."
        }
        "scope_changed" => {
            "Start discovery again without after and refresh get_session_context. Ask the operator to review access in DataStratum if the database or session changed."
        }
        "metadata_unavailable" => {
            "Check server availability, engine support and the database role in DataStratum. Treat missing measurements as unknown."
        }
        "operation_unsupported" => {
            "Check get_connection_capabilities and choose an operation supported by this target."
        }
        "result_too_large" => {
            "Use a smaller limit for a paged read. For comparison, narrow to an exact object or ask the operator to review a smaller scope."
        }
        "operation_not_shared" | "permission_denied" => {
            "Check the exact target and permissions in get_session_context. Ask the operator to grant the missing operation in DataStratum."
        }
        "invalid_arguments" => {
            "Check tools/list and pass exactly one supported argument form. Obtain opaque handles and catalog names through discovery."
        }
        "authorization_required" => {
            "Ask the user to approve this assistant in DataStratum, then call get_session_context."
        }
        "request_in_progress" => {
            "Wait for the current request to finish before calling another tool."
        }
        "cancelled" | "request_timeout" => {
            "Check the desktop for the request or outcome before resubmitting. Reconnect if the session ended."
        }
        "delivery_failed" => {
            "Check the desktop for the request or outcome. For a paged read, retry with a smaller limit if the session is still active."
        }
        _ => "Check the current grant and request status in DataStratum.",
    }
}
fn rpc(message: &'static str) -> ErrorData {
    ErrorData::new(
        ErrorCode(-32001),
        message,
        Some(json!({"nextStep":recovery(message)})),
    )
}
fn denied(message: &str) -> CallToolResponse {
    let mut result = CallToolResult::error(vec![ContentBlock::text(message.to_owned())]);
    result.structured_content = Some(json!({"code":message,"nextStep":recovery(message)}));
    result.into()
}
fn linked(client: Client, pairing: Pairing) -> State {
    match pairing {
        Pairing::Resumed => State::Ready(client),
        Pairing::Unpaired => State::Unpaired(client),
    }
}
/// Plain status for an unauthorized session. It never contains a code.
fn authorization(access: &Access, error: bool) -> CallToolResponse {
    let (kind, reachable, next) = match access {
        Access::NotRequested => (
            "not_requested",
            true,
            "Call request_access, or the DataStratum tool you need, to ask the user for approval in DataStratum.",
        ),
        Access::Pending => (
            "pending",
            true,
            "The request is waiting in DataStratum. Do not repeat it. Ask the user to choose Review request in DataStratum and type the code from the DataStratum pairing window, then call get_session_context.",
        ),
        Access::Rejected => (
            "rejected",
            true,
            "The user rejected access for this conversation. Do not ask again from this conversation.",
        ),
        Access::Unavailable => (
            "unavailable",
            false,
            "DataStratum is not running or cannot be reached. Ask the user to open DataStratum, then call request_access.",
        ),
        Access::ProofRequired => (
            "proof_required",
            true,
            "Complete io.datastratum/prove with this client's signing key before using DataStratum tools.",
        ),
        Access::Refused(_) => (
            "refused",
            true,
            "DataStratum is not accepting another request from this assistant now. Ask the user to review the pending requests in DataStratum, then try again later.",
        ),
        Access::Ready | Access::Closed => ("authorized", true, ""),
    };
    let mut body = json!({
        "status":"authorization_required",
        "authorization":kind,
        "desktopReachable":reachable,
        "nextStep":next,
    });
    if let Access::Refused(reason) = access {
        body["reason"] = json!(reason);
    }
    if error {
        body["code"] = json!("authorization_required");
    }
    let text = body.to_string();
    let mut result = if error {
        CallToolResult::error(vec![ContentBlock::text(text)])
    } else {
        CallToolResult::success(vec![ContentBlock::text(text)])
    };
    result.structured_content = Some(body);
    result.into()
}
async fn connect(link: &Link, label: String) -> io::Result<(Client, Pairing)> {
    Challenge::begin_with(link, label, None)
        .await?
        .prove(None)
        .await
}
impl Bridge {
    /// Resolve this process's access without waiting for the operator. With
    /// `ask`, an unpaired session creates or reuses its single request.
    async fn authorize(&self, state: &mut State, ask: bool) -> Access {
        loop {
            match state {
                State::Ready(_) => return Access::Ready,
                State::Pending => return Access::Pending,
                State::Rejected => return Access::Rejected,
                State::Challenge(_) => return Access::ProofRequired,
                State::New | State::Closed => return Access::Closed,
                State::Idle(label) => match connect(&self.link, label.clone()).await {
                    Ok((client, pairing)) => *state = linked(client, pairing),
                    // The desktop refused this peer, for example a second
                    // session of a remembered assistant.
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                        return Access::Refused("unverified_peer".into());
                    }
                    Err(_) => return Access::Unavailable,
                },
                State::Unpaired(_) if !ask => return Access::NotRequested,
                State::Unpaired(_) => {
                    let label = self.label.get().cloned().unwrap_or_default();
                    // A dropped handler leaves Idle and closes this link.
                    let State::Unpaired(mut client) =
                        std::mem::replace(state, State::Idle(label.clone()))
                    else {
                        unreachable!()
                    };
                    return match client.request_pairing().await {
                        Ok(Ok(())) => {
                            *state = State::Pending;
                            let windows = !self.link.in_process();
                            tokio::spawn(watch(self.state.clone(), client, label, windows));
                            Access::Pending
                        }
                        Ok(Err(code)) if code == "session_ended" => Access::Unavailable,
                        Ok(Err(code)) => {
                            *state = State::Unpaired(client);
                            Access::Refused(code)
                        }
                        Err(_) => Access::Unavailable,
                    };
                }
            }
        }
    }
}
/// Own the desktop link while the request is pending. Show the code only when
/// the desktop asks, and close the window at once on any outcome or disconnect.
/// Inside the desktop no window is ever opened: it would start another process.
async fn watch(
    state: std::sync::Arc<Mutex<State>>,
    mut client: Client,
    label: String,
    windows: bool,
) {
    let mut window = None;
    let outcome = loop {
        match client.notice().await {
            Ok(Notice::Show(code)) => {
                drop(window.take());
                if windows {
                    window = crate::window::open(code).await.ok();
                }
            }
            Ok(Notice::Hide) => drop(window.take()),
            other => break other,
        }
    };
    drop(window);
    let mut state = state.lock().await;
    *state = match outcome {
        Ok(Notice::Approved) => State::Ready(client),
        Ok(Notice::Ended(reason)) if reason == "rejected" => State::Rejected,
        Ok(Notice::Ended(_)) => State::Unpaired(client),
        _ => State::Idle(label),
    };
}
impl ServerHandler for Bridge {
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[
            ProtocolVersion::V_2025_11_25,
            ProtocolVersion::V_2025_06_18,
            ProtocolVersion::V_2025_03_26,
            ProtocolVersion::V_2024_11_05,
        ])
    }
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "datastratum-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_protocol_version(ProtocolVersion::V_2025_11_25)
            .with_instructions(concat!(
                "Start with get_session_context. Its first page and the first page of unfiltered list_databases attempt to refresh future access explicitly consented to by the operator in DataStratum. ",
                "Choose a connection handle from connections and check its operations. When discovery returns nextAfter, pass it as after to the same tool with the same filters. Start discovery from the first page when grants change. ",
                "Use list_databases, list_objects or search_schema to discover exact object references. ",
                "Copy the namespace, name and kind into metadata calls. Continue with nextAfter as after and keep the same filters. ",
                "For SQL, use the connection's sqlGrant or a matching grant from sqlGrants or list_sql_grants. Send {grant, sql} with one statement. ",
                "Check the grant's default database and queryMode. restrictedSelect accepts simple SELECT on ordinary application tables in that database, joins, comparisons, COUNT(*), grouping, ordering and integer limits. Avoid views, functions, subqueries and CTEs in that mode. ",
                "A null expiresAt means no clock expiry. Always rediscover handles on reconnect. ",
                "A read or estimate with pending_approval has not run yet and needs a human decision. Pass its requestId as approval to get_approval_status. ",
                "Only after accepted, repeat that exact read with identical arguments once. Stop on decline, expiry or used. ",
                "If a response contains a result handle and pending_review, the statement has already run. Check get_query_result with that handle instead of running the SQL again. ",
                "Navigation and drafts may open automatically or wait for an operator. Check their status without resubmitting. ",
                "The desktop opens a draft as unsent SQL. For older reviews, follow legacyDiscovery and legacyOperations from session context. ",
                "When a grant is missing or expired, ask the operator to check access in DataStratum. ",
                "Before the operator approves this assistant, tools return authorization_required. Call request_access once, ask the user to approve it in DataStratum, and do not retry in a loop.",
            ))
    }
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        context.peer.set_peer_info(request.clone());
        let mut state = self.state.lock().await;
        if !matches!(*state, State::New) {
            return Err(rpc("invalid_session"));
        }
        *state = State::Closed;
        let offered = request
            .capabilities
            .experimental
            .as_ref()
            .and_then(|caps| caps.get(EXTENSION))
            .cloned()
            .map(|raw| serde_json::from_value::<OfferedKey>(Value::Object(raw)))
            .transpose()
            .map_err(|_| rpc("unverified_peer"))?;
        let label = request.client_info.name;
        let _ = self.label.set(label.clone());
        let mut info = self.get_info();
        let Some(offered) = offered else {
            *state = State::Idle(label);
            return Ok(info);
        };
        // A signing client needs a desktop challenge now. Without a running
        // desktop it continues as an ordinary unpaired client.
        *state = match Challenge::begin_with(&self.link, label.clone(), Some(offered.key)).await {
            Ok(challenge) => {
                info.capabilities.experimental = Some(BTreeMap::from([(
                    EXTENSION.into(),
                    json!({"challenge":challenge.message()})
                        .as_object()
                        .unwrap()
                        .clone(),
                )]));
                State::Challenge(challenge)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                State::Idle(label)
            }
            Err(_) => return Err(rpc("unverified_peer")),
        };
        Ok(info)
    }
    async fn on_custom_request(
        &self,
        request: CustomRequest,
        _: RequestContext<RoleServer>,
    ) -> Result<CustomResult, ErrorData> {
        if request.method != "io.datastratum/prove" {
            return Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                "method_not_found",
                None,
            ));
        }
        let proof: ClientProof = serde_json::from_value(request.params.unwrap_or(Value::Null))
            .map_err(|_| rpc("unverified_peer"))?;
        let mut state = self.state.lock().await;
        if !matches!(*state, State::Challenge(_)) {
            return Err(rpc("invalid_session"));
        }
        let State::Challenge(challenge) = std::mem::replace(&mut *state, State::Closed) else {
            unreachable!()
        };
        let (client, pairing) = challenge
            .prove(Some(proof.signature))
            .await
            .map_err(|_| rpc("unverified_peer"))?;
        *state = linked(client, pairing);
        Ok(CustomResult(json!({})))
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools::catalog()))
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // Reject overlapping tool invocations, but let a sequential request wait
        // for the previous response's private STDIO confirmation.
        let Ok(_call) = self.calls.try_acquire() else {
            return Ok(denied("request_in_progress"));
        };
        let mut state = tokio::select! {
            biased;
            _=ctx.ct.cancelled()=>return Ok(denied("cancelled")),
            state=tokio::time::timeout(std::time::Duration::from_secs(10),self.state.lock())=>{
                match state { Ok(state)=>state, Err(_)=>return Ok(denied("request_in_progress")) }
            }
        };
        let name = request.name.as_ref();
        let ask = name != "get_session_context";
        if name == "request_access" && request.arguments.as_ref().is_some_and(|a| !a.is_empty()) {
            return Ok(denied("invalid_arguments"));
        }
        match self.authorize(&mut state, ask).await {
            Access::Ready => {}
            Access::Closed => return Ok(denied("invalid_session")),
            access => {
                let error = match name {
                    "get_session_context" => false,
                    "request_access" => !matches!(access, Access::Pending),
                    _ => true,
                };
                return Ok(authorization(&access, error));
            }
        }
        if name == "request_access" {
            let body = json!({"status":"authorized"});
            let mut result = CallToolResult::success(vec![ContentBlock::text(body.to_string())]);
            result.structured_content = Some(body);
            return Ok(result.into());
        }
        let State::Ready(mut client) = std::mem::replace(&mut *state, State::Closed) else {
            unreachable!()
        };
        // Cancellation drops the transport and retires the session's grant even if the SDK
        // cancels the entire handler future. An unread response cannot reach a later caller.
        let reply = tokio::select! {biased; _=ctx.ct.cancelled()=>return Ok(denied("cancelled")),r=tools::call(&mut client, request)=>r};
        match reply {
            Ok(result) => {
                *state = State::Ready(client);
                Ok(result)
            }
            Err(_) => Ok(denied("application_not_running")),
        }
    }
}
mod receipt;
mod session;
mod tools;

pub use session::{Reply, Session};

/// Serve one MCP client over STDIO for the life of this process.
pub async fn run(endpoint: Endpoint) -> i32 {
    let state = std::sync::Arc::new(Mutex::new(State::New));
    let bridge = Bridge {
        link: endpoint.into(),
        state: state.clone(),
        calls: tokio::sync::Semaphore::new(1),
        label: std::sync::OnceLock::new(),
    };
    let transport = rmcp::transport::async_rw::AsyncRwTransport::new_server(
        LimitedInput {
            read: tokio::io::stdin(),
            line: 0,
        },
        tokio::io::stdout(),
    );
    match bridge.serve(receipt::Output { transport, state }).await {
        Ok(service) => {
            if service.waiting().await.is_ok() {
                0
            } else {
                1
            }
        }
        Err(_) => 1,
    }
}
