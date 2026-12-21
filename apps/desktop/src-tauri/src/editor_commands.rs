use crate::{profiles::id, workbench::Workbench};
use datastratum_application::editor::EditorError;
use datastratum_core::{
    EditorBinding, EditorCloseError, EditorPage, EditorParameterOccurrence,
    EditorParameterStatement, EditorPlanSnapshot, EditorRange, EditorScope, EditorSnapshot,
    EditorStartError,
};
use datastratum_sql_text::{MAX_SQL_BYTES, Scope, Statement};
use tokio::sync::Semaphore;

#[cfg(test)]
mod estimate_tests;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod parameter_tests;
#[cfg(test)]
pub(crate) use parameter_tests::invoke as test_invoke;

static TEXT_WORKERS: Semaphore = Semaphore::const_new(4);

#[tauri::command]
pub async fn editor_draft_ticket(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    kind: datastratum_core::DraftTicketKind,
) -> Result<String, String> {
    Ok(workbench
        .draft_ticket(id(&session_id)?, kind)
        .await?
        .to_string())
}

pub(crate) async fn local_text<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    // The application refuses at once when every worker is taken. Tests run side by side in one
    // process and share this pool, so a test waits for its turn instead.
    #[cfg(not(test))]
    let permit = TEXT_WORKERS
        .try_acquire()
        .map_err(|_| "The SQL parser is busy. Try again.")?;
    #[cfg(test)]
    let permit = TEXT_WORKERS
        .acquire()
        .await
        .map_err(|_| "The local SQL parser stopped.")?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        task()
    })
    .await
    .map_err(|_| "The local SQL parser stopped.")?
}

async fn scoped_statements(
    source: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<Vec<Statement>, String> {
    if source.len() > MAX_SQL_BYTES {
        return Err("This SQL draft exceeds the 512 KiB limit.".into());
    }
    local_text(move || {
        datastratum_sql_text::plan(&source, start, end, text_scope(scope))
            .map_err(|e| e.to_string())
    })
    .await
}

pub(crate) fn text_scope(scope: EditorScope) -> Scope {
    match scope {
        EditorScope::All => Scope::All,
        EditorScope::Selection => Scope::Selection,
        EditorScope::Statement => Scope::Statement,
    }
}

pub(crate) fn editor_range(statement: &Statement) -> EditorRange {
    EditorRange {
        from: statement.from,
        to: statement.to,
        start_line: statement.start_line,
        end_line: statement.end_line,
    }
}

#[tauri::command]
pub async fn editor_preview(
    source: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<Vec<EditorRange>, String> {
    Ok(scoped_statements(source, start, end, scope)
        .await?
        .iter()
        .map(editor_range)
        .collect())
}

/// Describe only the requested scope. This command is local and never opens a database session.
#[tauri::command]
pub async fn editor_describe_parameters(
    source: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<Vec<EditorParameterStatement>, String> {
    Ok(scoped_statements(source, start, end, scope)
        .await?
        .iter()
        .map(parameter_statement)
        .collect())
}

fn parameter_statement(statement: &Statement) -> EditorParameterStatement {
    EditorParameterStatement {
        range: editor_range(statement),
        keys: statement.parameters().to_vec(),
        occurrences: statement
            .parameter_occurrences()
            .iter()
            .map(|site| EditorParameterOccurrence {
                key_index: site.index as u32,
                from: site.from,
                to: site.to,
                cast: site.cast.clone(),
            })
            .collect(),
    }
}

/// Check estimate eligibility and resolve original binding coordinates locally.
#[tauri::command]
pub async fn editor_describe_estimate(
    source: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<EditorParameterStatement, String> {
    if source.len() > MAX_SQL_BYTES {
        return Err("This SQL draft exceeds the 512 KiB limit.".into());
    }
    local_text(move || {
        datastratum_sql_text::plan_estimate(&source, start, end, text_scope(scope))
            .map(|statement| parameter_statement(&statement))
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn editor_validate_format(
    source: String,
    start: u32,
    end: u32,
    candidate: String,
) -> Result<(), String> {
    if source.len() > MAX_SQL_BYTES || candidate.len() > MAX_SQL_BYTES {
        return Err("This SQL draft exceeds the 512 KiB limit.".into());
    }
    local_text(move || {
        datastratum_sql_text::validate_format(&source, start, end, &candidate)
            .map_err(|e| e.to_string())
    })
    .await
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub enum EditorOpenError {
    Existing(String),
    Keyed(EditorStartError),
}

#[tauri::command]
pub async fn editor_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: Option<String>,
) -> Result<EditorSnapshot, EditorOpenError> {
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::SqlEditor,
        datastratum_core::UsageEngine::Postgresql,
    );
    if let Some(request) = request_id {
        let rejected = |message| EditorOpenError::Keyed(EditorStartError::Rejected { message });
        return workbench
            .open_lazy_editor(
                id(&session_id).map_err(rejected)?,
                id(&request).map_err(rejected)?,
            )
            .await
            .map_err(rejected);
    }
    workbench
        .open_editor(id(&session_id).map_err(EditorOpenError::Existing)?)
        .await
        .map_err(EditorOpenError::Existing)
}

#[tauri::command]
pub async fn editor_release_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    request_id: String,
) -> Result<bool, String> {
    workbench
        .release_lazy_editor(id(&session_id)?, id(&request_id)?)
        .await
}

#[tauri::command]
pub async fn editor_peek(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<EditorSnapshot, String> {
    let snapshot = workbench
        .attached_editor(id(&session_id)?, id(&editor_id)?)?
        .peek();
    // The page shows each failed statement's SQLSTATE; only its class is counted.
    for code in snapshot
        .batch
        .iter()
        .flat_map(|batch| &batch.statements)
        .filter_map(|statement| statement.sqlstate.as_deref())
    {
        crate::usage_statistics::error_shown(datastratum_core::UsageEngine::Postgresql, code);
    }
    Ok(snapshot)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn editor_start(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    previous_run_id: Option<String>,
    request_id: String,
    source: String,
    start: u32,
    end: u32,
    scope: EditorScope,
    bindings: Option<Vec<EditorBinding>>,
    time_limit_seconds: Option<u32>,
) -> Result<EditorSnapshot, EditorStartError> {
    if source.len() > MAX_SQL_BYTES {
        return Err(rejected("This SQL draft exceeds the 512 KiB limit.".into()));
    }
    let time_limit = datastratum_core::editor_time_limit(
        time_limit_seconds,
        workbench.production_target().await,
    )
    .map_err(|error| rejected(error.to_string()))?;
    let previous = previous_run_id
        .as_deref()
        .map(id)
        .transpose()
        .map_err(rejected)?;
    let request = id(&request_id).map_err(rejected)?;
    workbench
        .editor(
            id(&session_id).map_err(rejected)?,
            id(&editor_id).map_err(rejected)?,
        )
        .await
        .map_err(rejected)?
        .start_within(
            previous,
            request,
            source,
            start,
            end,
            scope,
            bindings.unwrap_or_default(),
            time_limit,
        )
        .await
        .map_err(start_error)
}

fn rejected(message: String) -> EditorStartError {
    EditorStartError::Rejected { message }
}

fn start_error(error: EditorError) -> EditorStartError {
    match error {
        EditorError::Closed | EditorError::Worker | EditorError::Stale | EditorError::Busy => {
            EditorStartError::Unconfirmed {
                message: error.to_string(),
            }
        }
        _ => rejected(error.to_string()),
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn editor_estimate(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    previous_estimate_id: Option<String>,
    request_id: String,
    source: String,
    start: u32,
    end: u32,
    scope: EditorScope,
    bindings: Option<Vec<EditorBinding>>,
) -> Result<EditorPlanSnapshot, EditorStartError> {
    if source.len() > MAX_SQL_BYTES {
        return Err(rejected("This SQL draft exceeds the 512 KiB limit.".into()));
    }
    let previous = previous_estimate_id
        .as_deref()
        .map(id)
        .transpose()
        .map_err(rejected)?;
    let request = id(&request_id).map_err(rejected)?;
    let editor = workbench
        .editor(
            id(&session_id).map_err(rejected)?,
            id(&editor_id).map_err(rejected)?,
        )
        .await
        .map_err(rejected)?;
    editor
        .estimate(
            previous,
            request,
            source,
            start,
            end,
            scope,
            bindings.unwrap_or_default(),
        )
        .await
        .map_err(start_error)
}

#[tauri::command]
pub async fn editor_estimate_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<Option<EditorPlanSnapshot>, String> {
    Ok(workbench
        .attached_editor(id(&session_id)?, id(&editor_id)?)?
        .plan_status())
}

/// Read the original PostgreSQL JSON only for the explicitly named completed estimate.
#[tauri::command]
pub async fn editor_estimate_json(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    estimate_id: String,
) -> Result<String, String> {
    let estimate = id(&estimate_id)?;
    workbench
        .editor(id(&session_id)?, id(&editor_id)?)
        .await?
        .plan_native_json(estimate)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn editor_cancel_estimate(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    estimate_id: String,
) -> Result<EditorPlanSnapshot, String> {
    workbench
        .attached_editor(id(&session_id)?, id(&editor_id)?)?
        .cancel_plan(id(&estimate_id)?)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn editor_cancel(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    run_id: String,
) -> Result<EditorSnapshot, String> {
    workbench
        .attached_editor(id(&session_id)?, id(&editor_id)?)?
        .cancel(id(&run_id)?)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn editor_page(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    run_id: String,
    statement: u32,
    index: u32,
    page_size: Option<usize>,
) -> Result<EditorPage, String> {
    let editor = workbench.attached_editor(id(&session_id)?, id(&editor_id)?)?;
    let run = id(&run_id)?;
    match page_size {
        Some(size) => editor.page_sized(run, statement, index, size).await,
        None => editor.page(run, statement, index).await,
    }
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn editor_close(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<(), EditorCloseError> {
    let invalid = |message| EditorCloseError::Unconfirmed { message };
    workbench
        .close_editor(
            id(&session_id).map_err(invalid)?,
            id(&editor_id).map_err(invalid)?,
        )
        .await
}

#[tauri::command]
pub fn editor_attached(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    only_adopted: Option<bool>,
) -> Result<bool, String> {
    let state = workbench.editor_adopted(id(&session_id)?, id(&editor_id)?);
    Ok(if only_adopted.unwrap_or(false) {
        state == Some(true)
    } else {
        state.is_some()
    })
}

pub(crate) fn byte_offset(text: &str, target: u32) -> Option<usize> {
    let mut units = 0;
    for (i, ch) in text.char_indices() {
        if units == target {
            return Some(i);
        }
        units += ch.len_utf16() as u32;
        if units > target {
            return None;
        }
    }
    (units == target).then_some(text.len())
}
