use super::{State, Workbench};
use crate::{
    editor_commands::local_text,
    profiles::id,
    query_export::{
        OUTPUT_CLOSED, PageReader, PublishGuard, QueryOrigin, ResultCapture, RunCapture,
        UNCONFIRMED_OUTCOME,
    },
};
use datastratum_application::editor::Editor;
use datastratum_core::{
    Column, EditorState, QueryExportSink, QueryResultPage, QueryResultSource, QueryRunSource,
};
use datastratum_postgres::binary_result_type;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

fn guard(editor: &Editor, result: Option<(Uuid, u32)>) -> PublishGuard {
    let editor = editor.clone();
    Arc::new(move || {
        let editor = editor.clone();
        Box::pin(async move {
            editor
                .check_export_owner()
                .await
                .map_err(|error| error.to_string())?;
            if let Some((run, statement)) = result {
                editor
                    .completed_output(run, statement)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        })
    })
}

/// Built-in PostgreSQL types without a text value are kept as their binary
/// wire payload, which a file would show as bytea hex. Values of other
/// schemas' types are refused by the writer when they reach it.
fn text_unavailable(columns: &[Column]) -> Option<String> {
    let found: Vec<_> = columns
        .iter()
        .enumerate()
        .filter(|(_, column)| binary_result_type(&column.native_type))
        .map(|(index, column)| {
            format!("{} \"{}\" ({})", index + 1, column.name, column.native_type)
        })
        .collect();
    (!found.is_empty()).then(|| {
        datastratum_export::ExportError::NoExactText {
            columns: found.join(", "),
        }
        .to_string()
    })
}

async fn execute(
    editor: Editor,
    request: QueryRunSource,
    sink: QueryExportSink,
) -> Result<(), String> {
    if sink.is_cancelled() {
        return Err("Cancellation requested before dispatch.".into());
    }
    let run = sink.run_id().to_owned();
    let run_id = id(&run)?;
    editor
        .start_export(request, sink.clone())
        .await
        .map_err(|error| error.to_string())?;
    let mut cancelling = false;
    loop {
        let snapshot = editor.peek();
        let batch = snapshot
            .batch
            .as_ref()
            .filter(|batch| batch.id == run)
            .ok_or_else(|| {
                format!(
                    "{UNCONFIRMED_OUTCOME}The owning editor did not confirm the statement outcome."
                )
            })?;
        if !batch.active {
            let [statement] = batch.statements.as_slice() else {
                return Err("The owning editor returned an unexpected execution scope.".into());
            };
            return match statement.state {
                EditorState::Completed if statement.rows.parse::<u64>().ok() == Some(sink.rows_sent()) => Ok(()),
                EditorState::Completed if sink.is_closed() => Err(OUTPUT_CLOSED.into()),
                EditorState::Completed => Err("PostgreSQL acknowledged the statement, but the export did not receive every result row.".into()),
                EditorState::OutcomeUnknown => Err(format!("{UNCONFIRMED_OUTCOME}{}", statement.message.as_deref().unwrap_or("PostgreSQL did not confirm the statement outcome."))),
                _ => Err(statement.message.clone().unwrap_or_else(|| "The database did not confirm successful completion.".into())),
            };
        }
        if !cancelling && sink.is_cancelled() {
            let _ = editor.cancel(run_id).await;
            cancelling = true;
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
}

impl Workbench {
    async fn pg_export_owner(
        &self,
        session: &str,
        tab: &str,
    ) -> Result<(Editor, QueryOrigin), String> {
        let catalog = id(session)?;
        let editor = self.editor(catalog, id(tab)?).await?;
        let mut state = self.state.lock().await;
        self.current_editors(&mut state, catalog).await?;
        let State::Connected(target) = &*state else {
            return Err("The owning PostgreSQL connection closed.".into());
        };
        Ok((
            editor,
            QueryOrigin {
                connection_id: target.target.connection_id.clone(),
                connection_revision: target.target.connection_revision,
                database: target.target.database.clone(),
                role: String::new(),
                editor_id: tab.to_owned(),
            },
        ))
    }

    pub(crate) async fn capture_pg_result(
        &self,
        request: &QueryResultSource,
    ) -> Result<ResultCapture, String> {
        if request.result != 0 {
            return Err("PostgreSQL stores one result set per statement.".into());
        }
        let (editor, origin) = self
            .pg_export_owner(&request.session_id, &request.editor_id)
            .await?;
        let run = id(&request.run_id)?;
        let statement = request.statement;
        let (columns, rows, _, complete) = editor
            .completed_output(run, statement)
            .map_err(|error| error.to_string())?;
        let text_unavailable = text_unavailable(&columns);
        let guard = guard(&editor, Some((run, statement)));
        let read: PageReader = Arc::new(move |page: QueryResultPage| {
            let editor = editor.clone();
            Box::pin(async move {
                match page.size {
                    Some(size) => {
                        editor
                            .page_sized(run, statement, page.index, size as usize)
                            .await
                    }
                    None => editor.page(run, statement, page.index).await,
                }
                .map_err(|error| error.to_string())
            })
        });
        Ok(ResultCapture {
            origin,
            columns,
            rows,
            read,
            guard,
            text_unavailable,
            entire_unavailable: (!complete)
                .then(|| "The original result was only partially captured.".into()),
        })
    }

    pub(crate) async fn capture_pg_run(
        &self,
        request: &QueryRunSource,
    ) -> Result<RunCapture, String> {
        if request.sequence.is_some() {
            return Err("PostgreSQL query export does not use an execution sequence.".into());
        }
        let (editor, origin) = self
            .pg_export_owner(&request.session_id, &request.editor_id)
            .await?;
        let guard = guard(&editor, None);
        let request = request.clone();
        let reviewing = editor.clone();
        let preview = request.clone();
        let review_sql = local_text(move || {
            reviewing
                .review_export(&preview)
                .map_err(|error| error.to_string())
        })
        .await?;
        Ok(RunCapture {
            origin,
            review_sql,
            guard,
            execute: Box::new(move |sink| Box::pin(execute(editor, request, sink))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_results_name_builtin_columns_without_a_text_value() {
        let column = |name: &str, native_type: &str| Column {
            name: name.into(),
            native_type: native_type.into(),
        };
        let columns = [
            column("id", "int4"),
            column("span", "interval"),
            // Another schema's type may be an enum. The writer checks its values.
            column("mood", r#""public"."mood""#),
            column("tags", "_text"),
            column("raw", "bytea"),
        ];
        let reason = text_unavailable(&columns).unwrap();
        assert!(
            reason.contains(r#"2 "span" (interval), 4 "tags" (_text)"#),
            "{reason}"
        );
        assert!(
            !reason.contains("mood") && !reason.contains("raw"),
            "{reason}"
        );
        assert_eq!(text_unavailable(&columns[..1]), None);
    }
}
