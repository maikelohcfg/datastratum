use datastratum_mcp_bridge::{Challenge, Client, Describe, Endpoint, Pairing};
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
    state: Mutex<State>,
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
fn rpc(message: &'static str) -> ErrorData {
    ErrorData::new(ErrorCode(-32001), message, None)
}
fn denied(message: &str) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(message.to_owned())]).into()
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
        let schema = json!({"type":"object","additionalProperties":false,"required":["object","columns"],"properties":{"object":{"type":"string","minLength":1,"maxLength":259,"description":"Qualified object name shown in the approved desktop grant"},"columns":{"type":"array","minItems":1,"maxItems":3,"uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":63}}}});
        Ok(ListToolsResult::with_all_items(vec![Tool::new(
            "describe_object",
            "Return the approved column names, PostgreSQL types and nullability.",
            schema.as_object().unwrap().clone(),
        )]))
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Ok(mut state) = self.state.try_lock() else {
            return Ok(denied("request_in_progress"));
        };
        if !matches!(*state, State::Ready(..)) {
            return Ok(denied("permission_denied"));
        }
        let State::Ready(mut client, child) = std::mem::replace(&mut *state, State::Closed) else {
            unreachable!()
        };
        let request = if request.name == "describe_object" {
            request
                .arguments
                .and_then(|args| serde_json::from_value::<Describe>(Value::Object(args)).ok())
        } else {
            None
        };
        // Cancellation drops the transport and retires the session's grant even if the SDK
        // cancels the entire handler future. An unread response cannot reach a later caller.
        let reply = tokio::select! {biased; _=ctx.ct.cancelled()=>return Ok(denied("cancelled")),r=client.call(request)=>r};
        match reply {
            Ok(result) => {
                *state = State::Ready(client, child);
                Ok(match result {
                    Ok(columns) => CallToolResult::success(vec![ContentBlock::text(
                        json!({"columns":columns}).to_string(),
                    )])
                    .into(),
                    Err(code) => denied(&code),
                })
            }
            Err(_) => Ok(denied("application_not_running")),
        }
    }
}
pub(crate) async fn run(endpoint: Endpoint) -> i32 {
    let bridge = Bridge {
        endpoint,
        state: Mutex::new(State::New),
    };
    let transport = (
        LimitedInput {
            read: tokio::io::stdin(),
            line: 0,
        },
        tokio::io::stdout(),
    );
    match bridge.serve(transport).await {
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
