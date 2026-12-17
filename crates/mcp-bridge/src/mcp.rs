use datastratum_mcp_bridge::{Challenge, Client, Endpoint, Pairing};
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
    process::Child,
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
    endpoint: Endpoint,
    state: std::sync::Arc<Mutex<State>>,
    calls: tokio::sync::Semaphore,
}
enum State {
    New,
    Challenge(Challenge),
    Ready(Client, Option<Child>),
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
async fn activate(challenge: Challenge, signature: Option<String>) -> Result<State, ErrorData> {
    let (client, pairing) = challenge
        .prove(signature)
        .await
        .map_err(|_| rpc("unverified_peer"))?;
    let child = match pairing {
        Pairing::Code(code) => Some(
            crate::window::open(code)
                .await
                .map_err(|_| rpc("pairing_window_unavailable"))?,
        ),
        Pairing::Resumed => None,
    };
    Ok(State::Ready(client, child))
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
                "When a grant is missing or expired, ask the operator to check access in DataStratum.",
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
        let external = offered.is_some();
        let challenge = Challenge::begin(
            &self.endpoint,
            request.client_info.name,
            offered.map(|o| o.key),
        )
        .await
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                rpc("application_not_running")
            }
            _ => rpc("unverified_peer"),
        })?;
        let mut info = self.get_info();
        if external {
            info.capabilities.experimental = Some(BTreeMap::from([(
                EXTENSION.into(),
                json!({"challenge":challenge.message()})
                    .as_object()
                    .unwrap()
                    .clone(),
            )]));
            *state = State::Challenge(challenge);
        } else {
            *state = activate(challenge, None).await?;
        }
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
        *state = activate(challenge, Some(proof.signature)).await?;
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
        if !matches!(*state, State::Ready(..)) {
            return Ok(denied("permission_denied"));
        }
        let State::Ready(mut client, child) = std::mem::replace(&mut *state, State::Closed) else {
            unreachable!()
        };
        // Cancellation drops the transport and retires the session's grant even if the SDK
        // cancels the entire handler future. An unread response cannot reach a later caller.
        let reply = tokio::select! {biased; _=ctx.ct.cancelled()=>return Ok(denied("cancelled")),r=tools::call(&mut client, request)=>r};
        match reply {
            Ok(result) => {
                *state = State::Ready(client, child);
                Ok(result)
            }
            Err(_) => Ok(denied("application_not_running")),
        }
    }
}
mod receipt;
mod tools;

pub(crate) async fn run(endpoint: Endpoint) -> i32 {
    let state = std::sync::Arc::new(Mutex::new(State::New));
    let bridge = Bridge {
        endpoint,
        state: state.clone(),
        calls: tokio::sync::Semaphore::new(1),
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
