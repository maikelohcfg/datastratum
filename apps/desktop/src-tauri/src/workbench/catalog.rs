use super::{State, Workbench, mysql::MysqlSession};
use datastratum_activity::Action;
use datastratum_core::{
    MysqlCatalogColumn, MysqlCatalogColumns, MysqlCatalogError, MysqlCatalogErrorKind as Kind,
    MysqlCatalogObject, MysqlCatalogObjects, MysqlCatalogSource, OperationState, WorkbenchTarget,
};
use datastratum_mysql::{CatalogError, CatalogFailure, CatalogObject};
use uuid::Uuid;

pub(super) struct ListedObjects {
    id: String,
    objects: Vec<MysqlCatalogObject>,
}

#[derive(Clone, Copy, Default, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ListingPurpose {
    #[default]
    Inspect,
    Discover,
    Open,
}

fn error(kind: Kind, message: &str) -> MysqlCatalogError {
    MysqlCatalogError {
        kind,
        message: message.to_owned(),
        code: None,
        sqlstate: None,
    }
}

fn stale_page() -> MysqlCatalogError {
    error(
        Kind::StalePage,
        "This object page has changed. Refresh the catalog.",
    )
}

fn journal_error() -> MysqlCatalogError {
    error(Kind::Read, "The local activity journal is unavailable.")
}

fn revision_error(_: String) -> MysqlCatalogError {
    error(
        Kind::Read,
        "The saved profile revision could not be checked on this device.",
    )
}

fn driver_error(failure: CatalogError) -> MysqlCatalogError {
    use CatalogFailure::*;
    let kind = match failure.kind {
        Denied => Kind::Denied,
        Gone => Kind::Gone,
        Limit => Kind::Limit,
        Timeout | Connection => Kind::Closed,
        Invalid | DatabaseRequired | Unavailable => Kind::Read,
    };
    MysqlCatalogError {
        kind,
        message: failure.to_string(),
        code: failure.code,
        sqlstate: failure.sqlstate,
    }
}

pub(super) fn source_matches(source: &MysqlCatalogSource, target: &WorkbenchTarget) -> bool {
    source.connection_id == target.connection_id
        && source.connection_revision == target.connection_revision
        && source.session_id == target.session_id
        && source.database == target.database
}

fn source_error(state: &State) -> MysqlCatalogError {
    if matches!(state, State::ProfileClosed { changed: true }) {
        error(
            Kind::Revised,
            "The saved profile changed. Reopen it to browse its catalog.",
        )
    } else {
        error(
            Kind::Closed,
            "The catalog session is no longer active for this source.",
        )
    }
}

impl Workbench {
    async fn read_catalog<T>(
        &self,
        source: &MysqlCatalogSource,
        read: impl AsyncFnOnce(&mut MysqlSession) -> Result<T, MysqlCatalogError>,
    ) -> Result<T, MysqlCatalogError> {
        let mut state = self.state.lock().await;
        if !matches!(&*state, State::Mysql(session) if source_matches(source, &session.target)) {
            return Err(source_error(&state));
        }
        self.check_saved_source(&mut state)
            .await
            .map_err(revision_error)?;
        let State::Mysql(session) = &mut *state else {
            return Err(source_error(&state));
        };
        if session.target.database.is_empty() {
            return Err(driver_error(CatalogFailure::DatabaseRequired.into()));
        }
        let result = read(session).await;
        let closed = result.as_ref().is_err_and(|e| e.kind == Kind::Closed);
        // An independent desktop can revise the saved profile during any database or journal I/O.
        let current = self.check_saved_source(&mut state).await;
        if !matches!(*state, State::Mysql(_)) {
            return Err(source_error(&state));
        }
        if closed {
            self.end_closed_session(&mut state, false).await;
        }
        current.map_err(revision_error)?;
        result
    }
}

impl MysqlSession {
    pub(super) fn listed_object(
        &self,
        page_id: &str,
        object_name: &str,
    ) -> Result<MysqlCatalogObject, MysqlCatalogError> {
        self.catalog
            .as_ref()
            .into_iter()
            .chain(&self.explorer_catalog)
            .find(|p| p.id == page_id)
            .and_then(|p| p.objects.iter().find(|object| object.name == object_name))
            .cloned()
            .ok_or_else(stale_page)
    }

    pub(super) async fn finish_catalog<T>(
        &mut self,
        result: Result<T, CatalogError>,
    ) -> Result<T, MysqlCatalogError> {
        let state = if result.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let recorded = self.audit.finish(state).await;
        match result {
            Ok(data) => recorded.map(|()| data).map_err(|_| journal_error()),
            Err(cause) => {
                let mut diagnostic = driver_error(cause);
                if recorded.is_err() {
                    diagnostic
                        .message
                        .push_str(" The local activity journal could not record the outcome.");
                }
                Err(diagnostic)
            }
        }
    }

    async fn objects(
        &mut self,
        source: &MysqlCatalogSource,
        after: Option<String>,
        search: &str,
        purpose: ListingPurpose,
    ) -> Result<MysqlCatalogObjects, MysqlCatalogError> {
        if after.as_ref().is_some_and(|s| {
            s.is_empty() || s.len() > 256 || s.chars().count() > 64 || s.contains('\0')
        }) {
            return Err(stale_page());
        }
        if purpose == ListingPurpose::Inspect {
            self.catalog = None;
        } else if purpose == ListingPurpose::Open {
            self.explorer_catalog = None;
        }
        self.audit
            .begin(Action::Metadata)
            .await
            .map_err(|_| journal_error())?;
        let read = self.client.find_objects(after.as_deref(), search).await;
        let page = self.finish_catalog(read).await?;
        let objects: Vec<_> = page
            .objects
            .into_iter()
            .map(|table| MysqlCatalogObject {
                name: table.name,
                object_type: table.object_type,
                engine: table.engine,
            })
            .collect();
        let page_id = Uuid::new_v4().to_string();
        if purpose != ListingPurpose::Discover {
            let listed = Some(ListedObjects {
                id: page_id.clone(),
                objects: objects.clone(),
            });
            if purpose == ListingPurpose::Open {
                self.explorer_catalog = listed;
            } else {
                self.catalog = listed;
            }
        }
        Ok(MysqlCatalogObjects {
            source: source.clone(),
            page_id,
            after,
            next_after: page.next,
            objects,
        })
    }

    async fn columns(
        &mut self,
        source: &MysqlCatalogSource,
        page_id: String,
        object_name: String,
        after: Option<u32>,
    ) -> Result<MysqlCatalogColumns, MysqlCatalogError> {
        let object = self.listed_object(&page_id, &object_name)?;
        if after == Some(0) {
            return Err(stale_page());
        }
        self.audit
            .begin(Action::Metadata)
            .await
            .map_err(|_| journal_error())?;
        let table = CatalogObject {
            name: object.name.clone(),
            object_type: object.object_type.clone(),
            engine: object.engine.clone(),
        };
        let read = self.client.list_columns(&table, after).await;
        if read.as_ref().is_err_and(|e| e.kind == CatalogFailure::Gone) {
            for listed in self
                .catalog
                .iter_mut()
                .chain(self.explorer_catalog.iter_mut())
            {
                listed
                    .objects
                    .retain(|candidate| candidate.name != object.name);
            }
        }
        let page = self.finish_catalog(read).await?;
        let columns = page
            .columns
            .into_iter()
            .map(|c| MysqlCatalogColumn {
                ordinal: c.ordinal,
                name: c.name,
                native_type: c.native_type,
                nullable: c.nullable,
                primary_key_ordinal: c.primary_key_position,
            })
            .collect();
        Ok(MysqlCatalogColumns {
            source: source.clone(),
            page_id,
            object,
            after,
            next_after: page.next,
            columns,
        })
    }
}

#[tauri::command]
pub(crate) async fn mysql_catalog_complete(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    table: Option<String>,
    prefix: String,
) -> Result<Vec<datastratum_core::Column>, MysqlCatalogError> {
    workbench
        .read_catalog(&source, async |session| {
            session
                .audit
                .begin(Action::Metadata)
                .await
                .map_err(|_| journal_error())?;
            let read = session
                .client
                .complete_catalog(table.as_deref(), &prefix)
                .await;
            session.finish_catalog(read).await
        })
        .await
}

#[tauri::command]
pub(crate) async fn mysql_catalog_objects(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    after: Option<String>,
    search: Option<String>,
    purpose: Option<ListingPurpose>,
) -> Result<MysqlCatalogObjects, MysqlCatalogError> {
    workbench
        .read_catalog(&source, async |session| {
            session
                .objects(
                    &source,
                    after,
                    search.as_deref().unwrap_or_default(),
                    purpose.unwrap_or_default(),
                )
                .await
        })
        .await
}

#[tauri::command]
pub(crate) async fn mysql_catalog_columns(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    page_id: String,
    object_name: String,
    after: Option<u32>,
) -> Result<MysqlCatalogColumns, MysqlCatalogError> {
    workbench
        .read_catalog(&source, async |session| {
            session.columns(&source, page_id, object_name, after).await
        })
        .await
}
