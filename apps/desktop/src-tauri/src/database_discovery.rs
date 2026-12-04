use crate::{
    mongo_browser::MongoBrowser,
    workbench::Workbench,
    workspaces::{Scoped, Workspace},
};
use datastratum_core::ConnectionDiscoveryPage;

pub(crate) const NAME_PAGE_SIZE: usize = 40;
pub(crate) const STALE: &str =
    "This discovery request belongs to a different or closed connection session.";

pub(crate) fn validate_cursor(after: Option<&str>, limit: usize) -> Result<(), String> {
    if after.is_some_and(|after| after.is_empty() || after.len() > limit || after.contains('\0')) {
        Err("The discovery page cursor is invalid. Refresh the database list.".into())
    } else {
        Ok(())
    }
}

pub(crate) fn names_page(mut names: Vec<String>) -> ConnectionDiscoveryPage {
    let more = names.len() > NAME_PAGE_SIZE;
    names.truncate(NAME_PAGE_SIZE);
    let next = names.last().filter(|_| more).cloned();
    ConnectionDiscoveryPage {
        names,
        next,
        limited: false,
        message: None,
    }
}

pub(crate) fn limited(
    current: &str,
    after: Option<&str>,
    message: String,
) -> ConnectionDiscoveryPage {
    ConnectionDiscoveryPage {
        names: (after.is_none() && !current.is_empty())
            .then(|| current.to_owned())
            .into_iter()
            .collect(),
        next: None,
        limited: true,
        message: Some(message),
    }
}

fn publish(
    workspace: &Workspace,
    result: Result<ConnectionDiscoveryPage, String>,
) -> Result<ConnectionDiscoveryPage, String> {
    if workspace.is_closing() {
        Err(STALE.into())
    } else {
        result
    }
}

#[tauri::command]
pub(crate) async fn connection_databases(
    workbench: Scoped<Workbench>,
    mongo: Scoped<MongoBrowser>,
    session_id: String,
    after: Option<String>,
) -> Result<ConnectionDiscoveryPage, String> {
    let key = workbench.keys.held();
    let documents = mongo.held();
    let result = if key.saved && key.owns(&session_id) {
        workbench
            .keys
            .discover_databases(&session_id, after.as_deref())
            .await
    } else if documents.saved && documents.owns(&session_id) {
        mongo
            .discover_databases(&session_id, after.as_deref())
            .await
    } else {
        workbench
            .discover_relational(&session_id, after.as_deref(), false)
            .await
    };
    publish(workbench.workspace(), result)
}

#[tauri::command]
pub(crate) async fn connection_schemas(
    workbench: Scoped<Workbench>,
    session_id: String,
    after: Option<String>,
) -> Result<ConnectionDiscoveryPage, String> {
    let result = workbench
        .discover_relational(&session_id, after.as_deref(), true)
        .await;
    publish(workbench.workspace(), result)
}

#[tauri::command]
pub(crate) async fn connection_collections(
    mongo: Scoped<MongoBrowser>,
    session_id: String,
    after: Option<String>,
) -> Result<ConnectionDiscoveryPage, String> {
    if !mongo.held().owns(&session_id) {
        return Err(STALE.into());
    }
    let result = mongo
        .discover_collections(&session_id, after.as_deref())
        .await;
    publish(mongo.workspace(), result)
}
