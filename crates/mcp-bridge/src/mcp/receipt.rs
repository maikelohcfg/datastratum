//! The desktop spends the one-use grant at IPC dispatch. Confirm delivery only
//! after the SDK has flushed this particular MCP response to the client pipe.
use super::State;
use rmcp::{
    RoleServer,
    model::{JsonRpcMessage, ServerResult},
    service::{RxJsonRpcMessage, TxJsonRpcMessage},
    transport::Transport,
};
use std::{io, sync::Arc};
use tokio::sync::Mutex;

pub(super) const MARKER: &str = "io.datastratum/internal-row-receipt";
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
                    tool.meta
                        .take()
                        .and_then(|m| m.0.get(MARKER)?.as_str().map(str::to_owned))
                }
                _ => None,
            },
            _ => None,
        };
        let sent = self.transport.send(message);
        let state = self.state.clone();
        async move {
            sent.await?;
            if let Some(grant) = grant {
                let mut state = state.lock().await;
                if let State::Ready(client, _) = &mut *state
                    && client.confirm_row_stdout(grant).await.is_err()
                {
                    *state = State::Closed;
                }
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
