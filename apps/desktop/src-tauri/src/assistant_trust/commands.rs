//! Operator commands for assistant sign-in. Each is an explicit operator action in a
//! workbench window. No code, token or session header value is returned.
use super::AssistantTrust;
use datastratum_core::{
    McpAssistantApproveResult, McpAssistantEndpoint, McpAssistantTrust, McpAssistantsState,
};
use tauri::State;

#[tauri::command]
pub(crate) async fn mcp_assistants_state(
    state: State<'_, AssistantTrust>,
) -> Result<McpAssistantsState, String> {
    Ok(state.state().await)
}

#[tauri::command]
pub(crate) async fn mcp_assistants_endpoint_set(
    state: State<'_, AssistantTrust>,
    enabled: bool,
) -> Result<McpAssistantEndpoint, String> {
    Ok(state.set_enabled(enabled).await)
}

/// `typed_code` is what the operator typed from the client's sign-in page. The trust
/// choice has no default.
#[tauri::command]
pub(crate) async fn mcp_assistants_login_approve(
    state: State<'_, AssistantTrust>,
    id: String,
    typed_code: String,
    trust: McpAssistantTrust,
) -> Result<McpAssistantApproveResult, String> {
    Ok(state.approve(&id, &typed_code, trust).await)
}

#[tauri::command]
pub(crate) async fn mcp_assistants_login_deny(
    state: State<'_, AssistantTrust>,
    id: String,
) -> Result<(), String> {
    state.deny(&id).await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn mcp_assistants_revoke_trust(
    state: State<'_, AssistantTrust>,
    id: String,
) -> Result<(), String> {
    state.revoke_trust(&id).await
}

/// Returns false when the session had already ended.
#[tauri::command]
pub(crate) async fn mcp_assistants_end_session(
    state: State<'_, AssistantTrust>,
    id: String,
) -> Result<bool, String> {
    Ok(state.end_session(&id).await)
}
