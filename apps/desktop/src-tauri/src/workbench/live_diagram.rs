use super::{CATALOG_EXPIRED, State, Workbench};
use crate::workspaces::Scoped;
use datastratum_activity::Action;
use datastratum_core::{DiagramEngine, DiagramPage, LiveDiagram, LiveDiagramTarget};

pub(crate) mod schema;

const STALE: &str =
    "This database diagram belongs to a database session that has ended or changed.";

pub(crate) fn check_page(page: &DiagramPage) -> Result<(), String> {
    if page.search.len() > 512
        || page.search.contains('\0')
        || page
            .after
            .iter()
            .chain(&page.exact)
            .chain(&page.related_to)
            .any(|table| {
                [&table.schema, &table.name]
                    .iter()
                    .any(|text| text.len() > 4096 || text.contains('\0'))
            })
    {
        return Err("The diagram search or page cursor exceeds its supported size.".into());
    }
    if page.related_to.is_some()
        && (page.exact.is_some() || !page.search.is_empty() || page.names_only == Some(true))
    {
        return Err("A related-table request must use one selected table.".into());
    }
    Ok(())
}

impl Workbench {
    async fn live_diagram(
        &self,
        source: LiveDiagramTarget,
        page: DiagramPage,
    ) -> Result<LiveDiagram, String> {
        let mut state = self.state.lock().await;
        self.check_saved_source(&mut state).await?;
        match (&mut *state, source.engine) {
            (State::Connected(c), DiagramEngine::Postgres)
                if c.target.session_id == source.session_id =>
            {
                self.reopen_catalog(&mut state).await?;
                let State::Connected(c) = &mut *state else {
                    return Err(STALE.into());
                };
                let database = c.target.database.clone();
                let result = c.metadata.live_diagram(&page).await;
                if c.metadata.expired() {
                    return Err(CATALOG_EXPIRED.into());
                }
                self.finish_metadata_read(&mut state).await?;
                if !matches!(&*state, State::Connected(current) if current.target.session_id==source.session_id)
                {
                    return Err(STALE.into());
                }
                let model = result.map_err(|error| error.to_string())?;
                if model.database != database {
                    return Err(STALE.into());
                }
                Ok(model)
            }
            (State::Mysql(c), DiagramEngine::Mysql | DiagramEngine::Mariadb)
                if c.target.session_id == source.session_id =>
            {
                let database = c.target.database.clone();
                c.audit
                    .begin(Action::Metadata)
                    .await
                    .map_err(|_| "The local activity journal is unavailable.")?;
                let result = c.client.live_diagram(&page).await;
                let result = c.finish_catalog(result).await;
                self.check_saved_source(&mut state).await?;
                if !matches!(&*state, State::Mysql(current) if current.target.session_id==source.session_id)
                {
                    return Err(STALE.into());
                }
                let model = result.map_err(|error| match (error.code, error.sqlstate) {
                    (Some(code), Some(sqlstate)) => {
                        format!("{} [Error {code}, SQLSTATE {sqlstate}]", error.message)
                    }
                    (Some(code), None) => format!("{} [Error {code}]", error.message),
                    _ => error.message,
                })?;
                if model.database != database || model.engine != source.engine {
                    return Err(STALE.into());
                }
                Ok(model)
            }
            (State::Sqlite(local), DiagramEngine::Sqlite)
                if local.receipt.session_id == source.session_id =>
            {
                let file = local.file.clone();
                let database = local.receipt.name.clone();
                tokio::task::spawn_blocking(move || {
                    file.lock()
                        .map_err(|_| STALE.to_owned())?
                        .live_diagram(database, &page)
                        .map_err(|error| error.to_string())
                })
                .await
                .map_err(|_| "The native SQLite diagram worker did not finish.")?
            }
            (State::Duckdb(local), DiagramEngine::Duckdb)
                if local.receipt.session_id == source.session_id =>
            {
                local
                    .live_diagram(page)
                    .await
                    .map_err(|error| error.message)
            }
            _ => Err(STALE.into()),
        }
    }
}

#[tauri::command]
pub(crate) async fn live_diagram_read(
    workbench: Scoped<Workbench>,
    source: LiveDiagramTarget,
    page: DiagramPage,
) -> Result<LiveDiagram, String> {
    check_page(&page)?;
    let engine = crate::usage_statistics::diagram_engine(source.engine);
    let model = workbench.live_diagram(source, page).await?;
    crate::usage_statistics::feature(datastratum_core::UsageFeature::Diagram, engine);
    if workbench.workspace().is_closing() {
        return Err(STALE.into());
    }
    Ok(model)
}
