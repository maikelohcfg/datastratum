//! The desktop spends the one-use grant at IPC dispatch. Confirm delivery only
//! after the SDK has flushed this particular MCP response to the client pipe.
use super::State;
use datastratum_mcp_bridge::FlushReceipt;
use rmcp::{
    RoleServer,
    model::{JsonRpcMessage, ServerResult},
    service::{RxJsonRpcMessage, TxJsonRpcMessage},
    transport::Transport,
};
use std::{io, sync::Arc};
use tokio::sync::Mutex;

pub(super) const MARKER: &str = "io.datastratum/internal-stdout-receipt";
pub(super) struct Output<T> {
    pub transport: T,
    pub state: Arc<Mutex<State>>,
}
impl<T: Transport<RoleServer, Error = io::Error>> Transport<RoleServer> for Output<T> {
    type Error = io::Error;
    fn send(
        &mut self,
        mut message: TxJsonRpcMessage<RoleServer>,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let grant = match &mut message {
            JsonRpcMessage::Response(r) => match &mut r.result {
                ServerResult::CallToolResult(tool)
                    if tool.meta.as_ref().is_some_and(|m| m.0.contains_key(MARKER)) =>
                {
                    tool.meta.take().and_then(|m| {
                        serde_json::from_value::<FlushReceipt>(m.0.get(MARKER)?.clone()).ok()
                    })
                }
                _ => None,
            },
            _ => None,
        };
        let sent = self.transport.send(message);
        let state = self.state.clone();
        async move {
            let Some(receipt) = grant else {
                return sent.await;
            };
            // Reserve the authenticated IPC stream before publishing the response.
            // A client may issue its next tool call immediately on seeing the newline.
            let mut state = state.lock().await;
            let State::Ready(mut client, child) = std::mem::replace(&mut *state, State::Closed)
            else {
                return Err(io::ErrorKind::NotConnected.into());
            };
            tokio::time::timeout(std::time::Duration::from_secs(15), sent).await??;
            if client.confirm_stdout(receipt).await.is_ok() {
                *state = State::Ready(client, child);
            }
            Ok(())
        }
    }
    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleServer>> {
        self.transport.receive().await
    }
    async fn close(&mut self) -> io::Result<()> {
        self.transport.close().await
    }
}
