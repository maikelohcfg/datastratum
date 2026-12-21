use crate::{profiles::id, workbench::Workbench};
use datastratum_core::{
    BuilderEditor, BuilderMetadata, BuilderPreview, BuilderQuery, TableApplyReceipt,
    TableChangeReview, TableDataInfo, TableDataPage, TableDraft, TableEditRequest, TableNavigation,
    TableQuery, TableVerification,
};
use uuid::Uuid;

fn reference(session: &str, tab: &str) -> Result<(Uuid, Uuid), String> {
    Ok((id(session)?, id(tab)?))
}

#[tauri::command]
pub async fn builder_metadata(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    foreign_key: Option<u32>,
    refresh: Option<bool>,
) -> Result<BuilderMetadata, String> {
    let (session, tab) = reference(&session_id, &tab_id)?;
    crate::usage_statistics::opened(
        workbench
            .table(session, tab)
            .await?
            .builder_metadata(foreign_key, refresh.unwrap_or(false))
            .await
            .map_err(|e| e.to_string()),
        datastratum_core::UsageFeature::QueryBuilder,
        datastratum_core::UsageEngine::Postgresql,
    )
}

#[tauri::command]
pub async fn builder_preview(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    catalog_id: String,
    query: BuilderQuery,
) -> Result<BuilderPreview, String> {
    let (session, tab) = reference(&session_id, &tab_id)?;
    workbench
        .table(session, tab)
        .await?
        .builder_preview(id(&catalog_id)?, query)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn builder_open_editor(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
    tab_id: String,
    catalog_id: String,
    query: BuilderQuery,
) -> Result<BuilderEditor, String> {
    let (session, tab) = reference(&session_id, &tab_id)?;
    workbench
        .open_builder_editor(session, id(&request_id)?, tab, id(&catalog_id)?, query)
        .await
}

#[tauri::command]
pub async fn builder_adopt_editor(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
    editor_id: String,
) -> Result<(), String> {
    workbench
        .adopt_builder_editor(id(&session_id)?, id(&request_id)?, id(&editor_id)?)
        .await
}

#[tauri::command]
pub async fn builder_release_editor(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
) -> Result<Option<String>, String> {
    workbench
        .release_builder_editor(id(&session_id)?, id(&request_id)?)
        .await
}

#[tauri::command]
pub async fn table_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
    schema: String,
    name: String,
) -> Result<TableDataInfo, String> {
    crate::usage_statistics::opened(
        workbench
            .open_table(id(&session_id)?, id(&request_id)?, &schema, &name)
            .await,
        datastratum_core::UsageFeature::TableData,
        datastratum_core::UsageEngine::Postgresql,
    )
}
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn table_page(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    request_id: String,
    query: TableQuery,
    after: Option<String>,
    seek: Option<usize>,
    remaining: Option<u16>,
    count: Option<bool>,
    before: Option<String>,
    last: Option<bool>,
    key: Option<String>,
) -> Result<TableDataPage, datastratum_core::TableReadError> {
    use datastratum_application::table::PageMove;
    use datastratum_core::TableReadError::{ReadFailed, SessionClosed};
    let invalid = |message| ReadFailed { message };
    let (catalog, tab) = reference(&session_id, &tab_id).map_err(invalid)?;
    let service = workbench
        .table(catalog, tab)
        .await
        .map_err(|message| SessionClosed { message })?;
    let request = id(&request_id).map_err(invalid)?;
    let last = last.unwrap_or(false);
    let positions = [
        after.is_some(),
        before.is_some(),
        seek.is_some(),
        last,
        key.is_some(),
    ];
    if positions.iter().filter(|set| **set).count() > 1 {
        return Err(invalid("A page read takes one position.".into()));
    }
    let result = if count.unwrap_or(false) {
        if positions.contains(&true) || remaining.is_some() {
            return Err(invalid("A count cannot include a page position.".into()));
        }
        service.count(request, query).await
    } else {
        let remaining = remaining.unwrap_or(query.limit);
        let movement = if let Some(after) = after {
            PageMove::Next(id(&after).map_err(invalid)?)
        } else if let Some(before) = before {
            PageMove::Previous(id(&before).map_err(invalid)?)
        } else if let Some(offset) = seek {
            PageMove::Seek(offset)
        } else if last {
            PageMove::Last
        } else if let Some(key) = key {
            PageMove::Key(key)
        } else {
            PageMove::First
        };
        service.browse(request, query, movement, remaining).await
    };
    match result {
        Ok(page) => Ok(page),
        Err(e) if !service.available().await => Err(SessionClosed {
            message: e.to_string(),
        }),
        Err(e) => Err(ReadFailed {
            message: e.to_string(),
        }),
    }
}
#[tauri::command]
pub async fn table_follow(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
    tab_id: String,
    row_id: String,
    foreign_key: u32,
    limit: u16,
) -> Result<Option<TableNavigation>, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench
        .follow(
            catalog,
            id(&request_id)?,
            tab,
            id(&row_id)?,
            foreign_key,
            limit,
        )
        .await
}
#[tauri::command]
pub async fn table_available(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
) -> Result<bool, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    Ok(workbench.table(catalog, tab).await?.available().await)
}
#[tauri::command]
pub async fn table_audit(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    review_id: String,
) -> Result<TableApplyReceipt, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench
        .attached_table(catalog, tab)?
        .audit(id(&review_id)?)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn table_draft(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
) -> Result<TableDraft, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    Ok(workbench.table(catalog, tab).await?.draft().await)
}
#[tauri::command]
pub async fn table_stage(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    version: u32,
    edit: TableEditRequest,
) -> Result<TableDraft, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench
        .table(catalog, tab)
        .await?
        .stage(version, edit)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn table_stage_many(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    version: u32,
    edits: Vec<TableEditRequest>,
) -> Result<TableDraft, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench
        .table(catalog, tab)
        .await?
        .stage_many(version, edits)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn table_discard(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    version: u32,
    change_id: Option<String>,
) -> Result<TableDraft, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench
        .table(catalog, tab)
        .await?
        .discard(version, change_id.as_deref().map(id).transpose()?)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn table_rebase(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    version: u32,
    review_id: String,
) -> Result<TableDraft, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench
        .table(catalog, tab)
        .await?
        .rebase(version, id(&review_id)?)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn table_review(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    version: u32,
) -> Result<TableChangeReview, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench
        .table(catalog, tab)
        .await?
        .review(version)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn table_apply(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    review_id: String,
) -> Result<TableApplyReceipt, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench
        .table(catalog, tab)
        .await?
        .apply(id(&review_id)?)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub fn table_receipt(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    review_id: String,
) -> Result<Option<TableApplyReceipt>, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    Ok(workbench
        .attached_table(catalog, tab)?
        .receipt(id(&review_id)?))
}
#[tauri::command]
pub async fn table_verify(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    review_id: String,
) -> Result<TableVerification, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench.verify_table(catalog, tab, id(&review_id)?).await
}
#[tauri::command]
pub fn table_cancel(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    request_id: String,
) -> Result<(), String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench
        .attached_table(catalog, tab)?
        .cancel(id(&request_id)?)
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn table_close_request(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
) -> Result<Option<String>, String> {
    workbench
        .close_table_request(id(&session_id)?, id(&request_id)?)
        .await
}
#[tauri::command]
pub async fn table_close(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
) -> Result<Option<String>, String> {
    let (catalog, tab) = reference(&session_id, &tab_id)?;
    workbench.close_table(catalog, tab).await
}
