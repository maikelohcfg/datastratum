use crate::{profiles::id, workbench::Workbench};
use datastratum_core::{
    BuilderEditor, PrivateDraftDocument, PrivateDraftError, PrivateDraftErrorKind,
    PrivateDraftSummary,
};
use uuid::Uuid;

fn parse_id(value: &str) -> Result<Uuid, PrivateDraftError> {
    id(value).map_err(|message| PrivateDraftError::new(PrivateDraftErrorKind::Invalid, message))
}

#[tauri::command]
pub async fn private_draft_list(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    earlier: bool,
) -> Result<Vec<PrivateDraftSummary>, PrivateDraftError> {
    workbench
        .with_private_drafts(parse_id(&session_id)?, None, async move |drafts| {
            drafts.list(earlier).await
        })
        .await
}

#[tauri::command]
pub async fn private_draft_prepare(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<String, PrivateDraftError> {
    workbench
        .with_private_drafts(
            parse_id(&session_id)?,
            Some(parse_id(&editor_id)?),
            async |drafts| Ok(drafts.prepare().await?.to_string()),
        )
        .await
}

#[tauri::command]
pub async fn private_draft_receipt(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    request_id: String,
) -> Result<Option<PrivateDraftDocument>, PrivateDraftError> {
    let request = parse_id(&request_id)?;
    workbench
        .with_private_drafts(
            parse_id(&session_id)?,
            Some(parse_id(&editor_id)?),
            async move |drafts| drafts.receipt(request).await,
        )
        .await
}

#[tauri::command]
pub async fn private_draft_create(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    request_id: String,
    generation: String,
    title: String,
    source: String,
) -> Result<PrivateDraftSummary, PrivateDraftError> {
    let (request, generation) = (parse_id(&request_id)?, parse_id(&generation)?);
    workbench
        .with_private_drafts(
            parse_id(&session_id)?,
            Some(parse_id(&editor_id)?),
            async move |drafts| drafts.create(request, generation, title, source).await,
        )
        .await
}

#[tauri::command]
pub async fn private_draft_update(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    draft_id: String,
    expected_version: u32,
    source: String,
) -> Result<PrivateDraftSummary, PrivateDraftError> {
    let draft = parse_id(&draft_id)?;
    workbench
        .with_private_drafts(
            parse_id(&session_id)?,
            Some(parse_id(&editor_id)?),
            async move |drafts| drafts.update(draft, expected_version, source).await,
        )
        .await
}

#[tauri::command]
pub async fn private_draft_read(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    revision: u32,
    draft_id: String,
) -> Result<PrivateDraftDocument, PrivateDraftError> {
    let draft = parse_id(&draft_id)?;
    workbench
        .with_private_drafts(parse_id(&session_id)?, None, async move |drafts| {
            drafts.read(revision, draft).await
        })
        .await
}

#[tauri::command]
pub async fn private_draft_remove(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    revision: u32,
    draft_id: String,
    expected_version: u32,
) -> Result<(), PrivateDraftError> {
    let draft = parse_id(&draft_id)?;
    workbench
        .with_private_drafts(parse_id(&session_id)?, None, async move |drafts| {
            drafts.remove(revision, draft, expected_version).await
        })
        .await
}

#[tauri::command]
pub async fn private_draft_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    draft_id: String,
    expected_version: u32,
    request_id: String,
) -> Result<BuilderEditor, String> {
    workbench
        .open_private_draft(
            id(&session_id)?,
            id(&draft_id)?,
            expected_version,
            id(&request_id)?,
        )
        .await
}

#[tauri::command]
pub async fn private_draft_adopt(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
    editor_id: String,
) -> Result<(), String> {
    workbench
        .adopt_private_draft(id(&session_id)?, id(&request_id)?, id(&editor_id)?)
        .await
}

#[tauri::command]
pub async fn private_draft_release(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
) -> Result<Option<String>, String> {
    workbench
        .release_private_draft(id(&session_id)?, id(&request_id)?)
        .await
}
