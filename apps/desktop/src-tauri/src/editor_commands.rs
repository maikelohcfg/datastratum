use crate::{profiles::id, workbench::Workbench};
use datastratum_application::editor::EditorError;
use datastratum_core::{
    EditorCloseError, EditorPage, EditorRange, EditorScope, EditorSnapshot, EditorStartError,
};
use datastratum_sql_text::{MAX_SQL_BYTES, Scope};
use tauri::State;
use tokio::sync::Semaphore;

static TEXT_WORKERS: Semaphore = Semaphore::const_new(4);

async fn local_text<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let permit = TEXT_WORKERS
        .try_acquire()
        .map_err(|_| "The SQL parser is busy. Try again.")?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        task()
    })
    .await
    .map_err(|_| "The local SQL parser stopped.")?
}

#[tauri::command]
pub async fn editor_preview(
    source: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<Vec<EditorRange>, String> {
    if source.len() > MAX_SQL_BYTES {
        return Err("This SQL draft exceeds the 512 KiB limit.".into());
    }
    local_text(move || {
        let scope = match scope {
            EditorScope::All => Scope::All,
            EditorScope::Selection => Scope::Selection,
            EditorScope::Statement => Scope::Statement,
        };
        Ok(datastratum_sql_text::plan(&source, start, end, scope)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|s| EditorRange {
                from: s.from,
                to: s.to,
                start_line: s.start_line,
                end_line: s.end_line,
            })
            .collect())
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

#[tauri::command]
pub async fn editor_open(
    workbench: State<'_, Workbench>,
    session_id: String,
) -> Result<EditorSnapshot, String> {
    workbench.open_editor(id(&session_id)?).await
}

#[tauri::command]
pub async fn editor_peek(
    workbench: State<'_, Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<EditorSnapshot, String> {
    Ok(workbench
        .attached_editor(id(&session_id)?, id(&editor_id)?)?
        .peek())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn editor_start(
    workbench: State<'_, Workbench>,
    session_id: String,
    editor_id: String,
    previous_run_id: Option<String>,
    request_id: String,
    source: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<EditorSnapshot, EditorStartError> {
    let rejected = |message| EditorStartError::Rejected { message };
    if source.len() > MAX_SQL_BYTES {
        return Err(rejected("This SQL draft exceeds the 512 KiB limit.".into()));
    }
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
        .start(previous, request, source, start, end, scope)
        .await
        .map_err(|error| match error {
            EditorError::Closed | EditorError::Worker | EditorError::Stale | EditorError::Busy => {
                EditorStartError::Unconfirmed {
                    message: error.to_string(),
                }
            }
            _ => rejected(error.to_string()),
        })
}

#[tauri::command]
pub async fn editor_cancel(
    workbench: State<'_, Workbench>,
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
    workbench: State<'_, Workbench>,
    session_id: String,
    editor_id: String,
    run_id: String,
    statement: u32,
    index: u32,
) -> Result<EditorPage, String> {
    workbench
        .attached_editor(id(&session_id)?, id(&editor_id)?)?
        .page(id(&run_id)?, statement, index)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn editor_close(
    workbench: State<'_, Workbench>,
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
    workbench: State<'_, Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<bool, String> {
    Ok(workbench
        .attached_editor(id(&session_id)?, id(&editor_id)?)
        .is_ok())
}
