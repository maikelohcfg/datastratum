use super::{TAB_GONE, Tab, Workbench, id, plan, source};
use crate::query_export::{PublishGuard, QueryOrigin, ResultCapture, RunCapture};
use crate::workbench::{row_pages::SavedSet, state_cell::StateCell};
use datastratum_core::{
    EditorScope, EditorState, QueryExportEngine, QueryResultSource, QueryRunSource,
    SqliteEditorResult, SqliteFileAccess,
};
use sha2::{Digest, Sha256};
use std::sync::{Arc, atomic::Ordering};

const NO_RESULT: &str = "This completed SQLite result is unavailable.";

async fn target(
    state: &StateCell,
    session_id: &str,
    editor_id: &str,
) -> Result<(Arc<Tab>, QueryOrigin), String> {
    let mut state = state.lock().await;
    let session = source(&mut state, session_id).await?;
    let tab = session
        .editors
        .open
        .get(&id(editor_id)?)
        .filter(|tab| !tab.retiring.load(Ordering::Acquire) && tab.view().snapshot.available)
        .cloned()
        .ok_or(TAB_GONE)?;
    Ok((
        tab,
        QueryOrigin {
            connection_id: session.receipt.selection_id.clone(),
            connection_revision: 1,
            database: session.receipt.name.clone(),
            role: match session.receipt.access {
                SqliteFileAccess::ReadOnly => "Read only",
                SqliteFileAccess::ReadWrite => "Read and write",
            }
            .into(),
            editor_id: editor_id.to_owned(),
        },
    ))
}

fn retained<'a>(
    view: &'a super::runner::View,
    request: &QueryResultSource,
) -> Result<(&'a SavedSet, &'a SqliteEditorResult), String> {
    let statement = request.statement as usize;
    let summary = view
        .snapshot
        .batch
        .as_ref()
        .filter(|batch| batch.id == request.run_id && view.snapshot.available)
        .and_then(|batch| batch.statements.get(statement))
        .filter(|entry| entry.state == EditorState::Completed)
        .and_then(|entry| entry.result.as_ref())
        .ok_or(NO_RESULT)?;
    let set = view
        .results
        .get(statement)
        .and_then(Option::as_ref)
        .ok_or(NO_RESULT)?;
    Ok((set, summary))
}

impl Workbench {
    pub(crate) async fn capture_sqlite_result(
        &self,
        request: &QueryResultSource,
    ) -> Result<ResultCapture, String> {
        if request.engine != QueryExportEngine::Sqlite || request.result != 0 {
            return Err(NO_RESULT.into());
        }
        let (tab, origin) = target(&self.state, &request.session_id, &request.editor_id).await?;
        let (columns, rows, default_pages, entire_unavailable) = {
            let view = tab.view();
            let (set, summary) = retained(&view, request)?;
            let rows = summary.rows.parse().map_err(|_| NO_RESULT)?;
            let reason = summary
                .limited
                .then(|| "The original SQLite result exceeded the preview retention limit.".into());
            (set.columns().to_vec(), rows, summary.pages, reason)
        };
        let request = request.clone();
        let checked = request.clone();
        let state = self.state.downgrade();
        let guard_tab = tab.clone();
        let guard: PublishGuard = Arc::new(move || {
            let state = state.upgrade();
            let request = checked.clone();
            let expected = guard_tab.clone();
            Box::pin(async move {
                let (tab, _) = target(
                    &state.ok_or(TAB_GONE)?,
                    &request.session_id,
                    &request.editor_id,
                )
                .await?;
                if !Arc::ptr_eq(&tab, &expected) {
                    return Err(TAB_GONE.into());
                }
                retained(&tab.view(), &request)?;
                Ok(())
            })
        });
        Ok(ResultCapture {
            origin,
            columns,
            rows,
            default_pages,
            entire_unavailable,
            guard,
            read: Arc::new(move |page| {
                let tab = tab.clone();
                let request = request.clone();
                Box::pin(async move {
                    let view = tab.view();
                    let (set, _) = retained(&view, &request)?;
                    set.page(page.index as usize, page.size.map(|size| size as usize))
                        .ok_or_else(|| "This SQLite result page is unavailable.".into())
                })
            }),
        })
    }

    pub(crate) async fn capture_sqlite_run(
        &self,
        request: &QueryRunSource,
    ) -> Result<RunCapture, String> {
        if request.engine != QueryExportEngine::Sqlite
            || !request.bindings.is_empty()
            || request.sequence.is_some()
        {
            return Err(
                "This SQLite editor does not accept export bindings or a request sequence.".into(),
            );
        }
        let previous = request.previous_run_id.as_deref().map(id).transpose()?;
        let (tab, origin) = target(&self.state, &request.session_id, &request.editor_id).await?;
        {
            let view = tab.view();
            let batch = view.snapshot.batch.as_ref();
            if batch.is_some_and(|batch| batch.active)
                || batch.map(|batch| batch.id.as_str()) != request.previous_run_id.as_deref()
            {
                return Err(
                    "This editor has a different or active run. Check its current status.".into(),
                );
            }
        }
        let scope = if request.start == request.end {
            EditorScope::Statement
        } else {
            EditorScope::Selection
        };
        let mut units = plan(request.sql.clone(), request.start, request.end, scope).await?;
        if units.len() != 1 {
            return Err("Select one SQLite statement to run and export.".into());
        }
        let unit = units.remove(0);
        let review_sql = unit.sql().to_owned();
        let digest = Sha256::new()
            .chain_update(b"sqlite query export")
            .chain_update(review_sql.as_bytes())
            .finalize()
            .into();
        let state = self.state.downgrade();
        let (session, editor) = (request.session_id.clone(), request.editor_id.clone());
        let expected = tab.clone();
        let guard: PublishGuard = Arc::new(move || {
            let state = state.upgrade();
            let (session, editor) = (session.clone(), editor.clone());
            let expected = expected.clone();
            Box::pin(async move {
                let (tab, _) = target(&state.ok_or(TAB_GONE)?, &session, &editor).await?;
                if !Arc::ptr_eq(&tab, &expected) {
                    return Err(TAB_GONE.into());
                }
                Ok(())
            })
        });
        Ok(RunCapture {
            origin,
            review_sql,
            guard,
            execute: Box::new(move |sink| {
                Box::pin(tab.run_export(unit, scope, previous, digest, sink))
            }),
        })
    }
}
