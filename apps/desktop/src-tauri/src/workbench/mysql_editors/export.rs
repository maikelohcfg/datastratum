use super::{SOURCE_GONE, TAB_GONE, Tab, Workbench, plan, results};
use crate::{
    profiles::id,
    query_export::{PublishGuard, QueryOrigin, ResultCapture, RunCapture},
};
use datastratum_core::{
    EditorPage, EditorScope, EditorState, MysqlEditorCell, QueryResultPage, QueryResultSource,
    QueryRunSource, ResultPage,
};
use std::sync::{Arc, atomic::Ordering};

impl Workbench {
    async fn mysql_export_tab(
        &self,
        session_id: &str,
        editor_id: &str,
    ) -> Result<(Arc<Tab>, QueryOrigin), String> {
        let editor_id = id(editor_id)?;
        let mut state = self.state.lock().await;
        self.check_saved_source(&mut state).await?;
        let super::State::Mysql(session) = &*state else {
            return Err(SOURCE_GONE.into());
        };
        if session.target.session_id != session_id {
            return Err(SOURCE_GONE.into());
        }
        let tab = session
            .editors
            .open
            .get(&editor_id)
            .cloned()
            .ok_or(TAB_GONE)?;
        let origin = QueryOrigin {
            connection_id: session.target.connection_id.clone(),
            connection_revision: session.target.connection_revision,
            database: session.target.database.clone(),
            role: session.target.mysql_username.clone().unwrap_or_default(),
            editor_id: editor_id.to_string(),
        };
        Ok((tab, origin))
    }

    pub(crate) async fn capture_mysql_result(
        &self,
        source: &QueryResultSource,
    ) -> Result<ResultCapture, String> {
        let (tab, origin) = self
            .mysql_export_tab(&source.session_id, &source.editor_id)
            .await?;
        let set = {
            let view = tab.view();
            let statement = view
                .snapshot
                .batch
                .as_ref()
                .filter(|b| b.id == source.run_id)
                .and_then(|b| b.statements.get(source.statement as usize))
                .ok_or("The selected result belongs to a previous run.")?;
            if statement.state != EditorState::Completed {
                return Err(
                    "The statement did not complete. Its result cannot be exported.".into(),
                );
            }
            view.results
                .get(source.statement as usize)
                .and_then(|sets| sets.get(source.result as usize))
                .filter(|set| !set.columns.is_empty() && !set.incomplete)
                .cloned()
                .ok_or("This result is unavailable or incomplete.")?
        };
        let summary = results::summary(&set);
        let entire_unavailable = if set.limited {
            Some(
                "The result reached the editor retention limit. Run and export to write every row."
                    .into(),
            )
        } else if set.rows.has_omitted_cells() {
            Some("The result contains values omitted by the editor. Run and export to write exact values.".into())
        } else {
            None
        };
        let columns = set.columns.clone();
        let rows = set.rows.len() as u64;
        let guard = tab.export_guard(Some(source.run_id.clone()));
        let reader_guard = Arc::clone(&guard);
        let read = Arc::new(
            move |page: QueryResultPage| -> crate::query_export::ExportFuture<EditorPage> {
                let set = Arc::clone(&set);
                let guard = Arc::clone(&reader_guard);
                Box::pin(async move {
                    guard().await?;
                    let page =
                        results::page(set, page.index as usize, page.size.map(|n| n as usize))
                            .await?;
                    guard().await?;
                    let rows = page.page.rows.into_iter().map(|row| {
                    row.into_iter().map(|cell| match cell {
                        MysqlEditorCell::Value(value) => Ok(value),
                        MysqlEditorCell::Omitted(_) => Err("This result page contains values omitted by the editor. Run and export to write exact values."),
                    }).collect::<Result<Vec<_>, _>>()
                }).collect::<Result<Vec<_>, _>>()?;
                    Ok(EditorPage {
                        columns: page.columns,
                        page: ResultPage {
                            rows,
                            encoded_bytes: page.page.encoded_bytes,
                        },
                        first_row: page.first_row,
                        page_count: Some(page.page_count),
                    })
                })
            },
        );
        Ok(ResultCapture {
            origin,
            columns,
            rows,
            default_pages: summary.pages,
            entire_unavailable,
            read,
            guard,
        })
    }

    pub(crate) async fn capture_mysql_run(
        &self,
        source: &QueryRunSource,
    ) -> Result<RunCapture, String> {
        if !source.bindings.is_empty() || source.sequence.is_some() {
            return Err(
                "MySQL query export does not accept bindings or an execution sequence.".into(),
            );
        }
        let (tab, origin) = self
            .mysql_export_tab(&source.session_id, &source.editor_id)
            .await?;
        let mode = tab.mode()?;
        let scope = if source.start == source.end {
            EditorScope::Statement
        } else {
            EditorScope::Selection
        };
        let statements = plan(
            source.sql.clone(),
            source.start,
            source.end,
            scope,
            mode.clone(),
        )
        .await?;
        if statements.len() != 1 {
            return Err("Choose one statement to run and export.".into());
        }
        let review_sql = statements[0].sql().to_owned();
        let previous = source.previous_run_id.clone();
        tab.check_start(&mode, previous.as_deref())?;
        let guard = tab.export_guard(None);
        let execute = Box::new(move |sink| -> crate::query_export::ExportFuture<()> {
            Box::pin(async move {
                tab.run_export(statements, scope, mode, previous.as_deref(), sink)
                    .await
            })
        });
        Ok(RunCapture {
            origin,
            execute,
            guard,
            review_sql,
        })
    }
}

impl Tab {
    fn export_guard(self: &Arc<Self>, run: Option<String>) -> PublishGuard {
        let tab = Arc::clone(self);
        Arc::new(move || {
            let tab = Arc::clone(&tab);
            let run = run.clone();
            Box::pin(async move {
                tab.current_revision().await?;
                if tab.retiring.load(Ordering::Acquire) {
                    return Err(TAB_GONE.into());
                }
                if let Some(run) = run
                    && tab
                        .view()
                        .snapshot
                        .batch
                        .as_ref()
                        .is_none_or(|b| b.id != run)
                {
                    return Err("The selected result belongs to a previous run.".into());
                }
                Ok(())
            })
        })
    }
}
