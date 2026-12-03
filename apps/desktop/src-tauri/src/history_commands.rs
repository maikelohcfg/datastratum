use crate::{profiles::id, workbench::Workbench};
use datastratum_core::{BuilderEditor, HistoryDetail, HistoryPage, HistoryPolicy};

#[tauri::command]
pub async fn query_history_policy(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
) -> Result<HistoryPolicy, String> {
    workbench
        .with_history(id(&session_id)?, async |history| history.policy().await)
        .await
}

#[tauri::command]
pub async fn query_history_set_policy(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    policy: HistoryPolicy,
) -> Result<HistoryPolicy, String> {
    workbench
        .with_history(id(&session_id)?, async |history| {
            history.set_policy(policy).await
        })
        .await
}

#[tauri::command]
pub async fn query_history_list(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    before: Option<String>,
    limit: u16,
) -> Result<HistoryPage, String> {
    workbench
        .with_history(id(&session_id)?, async move |history| {
            history.list(before, limit).await
        })
        .await
}

#[tauri::command]
pub async fn query_history_detail(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    entry_id: String,
) -> Result<Option<HistoryDetail>, String> {
    let entry = id(&entry_id)?;
    workbench
        .with_history(id(&session_id)?, async |history| {
            history.detail(entry).await
        })
        .await
}

#[tauri::command]
pub async fn query_history_delete(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    entry_id: String,
) -> Result<bool, String> {
    let entry = id(&entry_id)?;
    workbench
        .with_history(id(&session_id)?, async |history| {
            history.delete(entry).await
        })
        .await
}

#[tauri::command]
pub async fn query_history_clear(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
) -> Result<String, String> {
    let count = workbench
        .with_history(id(&session_id)?, async |history| history.clear().await)
        .await?;
    Ok(count.to_string())
}

#[tauri::command]
pub async fn query_history_open_draft(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    entry_id: String,
    request_id: String,
) -> Result<BuilderEditor, String> {
    workbench
        .open_history_draft(id(&session_id)?, id(&entry_id)?, id(&request_id)?)
        .await
}

#[tauri::command]
pub async fn query_history_adopt_draft(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
    editor_id: String,
) -> Result<(), String> {
    workbench
        .adopt_history_draft(id(&session_id)?, id(&request_id)?, id(&editor_id)?)
        .await
}

#[tauri::command]
pub async fn query_history_release_draft(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
) -> Result<Option<String>, String> {
    workbench
        .release_history_draft(id(&session_id)?, id(&request_id)?)
        .await
}
