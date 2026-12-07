use super::{
    State, Workbench,
    sqlite_files::{self, LocalSession},
};
use datastratum_core::{
    SqliteCatalogColumn, SqliteCatalogColumns, SqliteCatalogDirection as Direction,
    SqliteCatalogError, SqliteCatalogErrorKind as Kind, SqliteCatalogObject, SqliteCatalogObjects,
    SqliteColumnKind, SqliteObjectKind,
};
use datastratum_sqlite::{Session, catalog};
use uuid::Uuid;

pub(super) struct Listed {
    pages: Vec<SqliteCatalogObjects>,
    columns: Option<SqliteCatalogColumns>,
    inventory: bool,
}

impl Listed {
    pub(super) fn page(&self, page_id: &str) -> Option<&SqliteCatalogObjects> {
        self.pages.iter().find(|page| page.page_id == page_id)
    }
}

fn error(kind: Kind, message: &str) -> SqliteCatalogError {
    SqliteCatalogError {
        kind,
        message: message.into(),
        code: None,
        symbol: None,
    }
}
fn stale() -> SqliteCatalogError {
    error(
        Kind::Stale,
        "This catalog page has changed. Reload objects to continue.",
    )
}
fn closed() -> SqliteCatalogError {
    error(
        Kind::Closed,
        "This file session has ended. Return to its connection receipt.",
    )
}
fn limit() -> SqliteCatalogError {
    error(Kind::Limit, "The metadata exceeds the catalog read limit.")
}
fn owner<'a>(
    state: &'a mut State,
    session_id: &str,
) -> Result<&'a mut LocalSession, SqliteCatalogError> {
    match state {
        State::Sqlite(local) if local.receipt.session_id == session_id => Ok(local),
        _ => Err(closed()),
    }
}
fn offset(
    direction: Direction,
    page: Option<&str>,
    current: Option<(&str, u32, bool)>,
    rows: u32,
) -> Result<u32, SqliteCatalogError> {
    if direction == Direction::First {
        return if page.is_none() { Ok(0) } else { Err(stale()) };
    }
    let (id, start, has_next) = current.ok_or_else(stale)?;
    if page != Some(id) {
        return Err(stale());
    }
    match direction {
        Direction::Previous => start.checked_sub(rows).ok_or_else(stale),
        Direction::Next if has_next => start.checked_add(rows).ok_or_else(limit),
        _ => Err(stale()),
    }
}

// The workbench state lock binds native validation, the short SQLite read and
// installation of its result to the same file session.
async fn read<T: Send + 'static>(
    state: &mut State,
    session_id: &str,
    operation: impl FnOnce(&mut Session) -> Result<T, catalog::Error> + Send + 'static,
) -> Result<T, SqliteCatalogError> {
    let file = owner(state, session_id)?.file.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut db = file.lock().map_err(|_| catalog::Error::Unavailable(None))?;
        operation(&mut db)
    })
    .await
    .map_err(|_| error(Kind::Unavailable, "The native catalog worker stopped."))?;
    match result {
        Ok(page) => Ok(page),
        Err(catalog::Error::File(cause)) => {
            let receipt = owner(state, session_id)?.receipt.clone();
            let issue = sqlite_files::from_driver(cause);
            let response = SqliteCatalogError {
                kind: Kind::Closed,
                message: issue.message.clone(),
                code: issue.code,
                symbol: issue.symbol.clone(),
            };
            if let State::Sqlite(old) =
                std::mem::replace(state, State::SqliteClosed(receipt, issue))
            {
                let _ = old.close().await;
            }
            Err(response)
        }
        Err(catalog::Error::SchemaChanged) => {
            let local = owner(state, session_id)?;
            local.catalog = None;
            local.explorer_catalog = None;
            Err(error(
                Kind::Changed,
                "The schema changed since this page was read. Reload objects to read the current definitions.",
            ))
        }
        Err(catalog::Error::Limit) => Err(limit()),
        Err(catalog::Error::Busy(code)) => {
            let mut failure = error(
                Kind::Busy,
                "Another connection holds a database lock. Retry this read when the lock is released.",
            );
            failure.code = Some(code);
            failure.symbol = match code {
                5 => Some("SQLITE_BUSY".into()),
                6 => Some("SQLITE_LOCKED".into()),
                _ => None,
            };
            Err(failure)
        }
        Err(catalog::Error::ModuleUnavailable(code)) => Err(SqliteCatalogError {
            kind: Kind::Unavailable,
            message: "The SQLite module required by this object is unavailable in this session."
                .into(),
            code: Some(code),
            symbol: (code == 1).then(|| "SQLITE_ERROR".into()),
        }),
        Err(catalog::Error::Unavailable(code)) => {
            let mut failure = error(
                Kind::Unavailable,
                "SQLite could not read this catalog metadata.",
            );
            failure.code = code;
            if code == Some(1) {
                failure.symbol = Some("SQLITE_ERROR".into());
            }
            Err(failure)
        }
    }
}

#[tauri::command]
pub(crate) async fn sqlite_catalog_complete(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    table: Option<String>,
    prefix: String,
) -> Result<Vec<datastratum_core::Column>, SqliteCatalogError> {
    let mut state = workbench.state.lock().await;
    read(&mut state, &session_id, move |file| {
        file.catalog_complete(table.as_deref(), &prefix)
    })
    .await
}

#[tauri::command]
pub(crate) async fn sqlite_catalog_objects(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    page_id: Option<String>,
    direction: Direction,
    inventory: Option<bool>,
    explorer: Option<bool>,
) -> Result<SqliteCatalogObjects, SqliteCatalogError> {
    let mut state = workbench.state.lock().await;
    let inventory = inventory.unwrap_or(false);
    let explorer = explorer.unwrap_or(false);
    let local = owner(&mut state, &session_id)?;
    let listed = if explorer {
        &local.explorer_catalog
    } else {
        &local.catalog
    }
    .as_ref();
    if direction != Direction::First
        && (listed.is_none_or(|listed| listed.inventory != inventory)
            || inventory && direction != Direction::Next)
    {
        return Err(stale());
    }
    let current = listed.and_then(|listed| listed.pages.last());
    let start = offset(
        direction,
        page_id.as_deref(),
        current.map(|p| (p.page_id.as_str(), p.offset, p.has_next)),
        25,
    )?;
    let version = if direction == Direction::First {
        None
    } else {
        current.map(|p| p.schema_version)
    };
    let result = read(&mut state, &session_id, move |file| {
        file.catalog_objects(version, start)
    })
    .await?;
    let page = SqliteCatalogObjects {
        session_id: session_id.clone(),
        page_id: Uuid::new_v4().to_string(),
        schema_version: result.version,
        offset: start,
        has_previous: start != 0,
        has_next: result.has_more,
        objects: result
            .items
            .into_iter()
            .map(|o| SqliteCatalogObject {
                object_id: Uuid::new_v4().to_string(),
                name: o.name,
                kind: match o.kind {
                    catalog::ObjectKind::Table => SqliteObjectKind::Table,
                    catalog::ObjectKind::View => SqliteObjectKind::View,
                    catalog::ObjectKind::Virtual => SqliteObjectKind::Virtual,
                },
                strict: o.strict,
                without_rowid: o.without_rowid,
                column_count: o.column_count,
            })
            .collect(),
    };
    let local = owner(&mut state, &session_id)?;
    let listed = if explorer {
        &mut local.explorer_catalog
    } else {
        &mut local.catalog
    };
    if inventory && direction == Direction::Next {
        // Each page remains an opaque grant within this inventory generation.
        // The driver bounds the total schema to 2,048 entries before paging.
        listed.as_mut().ok_or_else(stale)?.pages.push(page.clone());
    } else {
        *listed = Some(Listed {
            pages: vec![page.clone()],
            columns: None,
            inventory,
        });
    }
    Ok(page)
}

#[tauri::command]
pub(crate) async fn sqlite_catalog_columns(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    page_id: String,
    object_id: String,
    columns_page_id: Option<String>,
    direction: Direction,
) -> Result<SqliteCatalogColumns, SqliteCatalogError> {
    let mut state = workbench.state.lock().await;
    let listed = owner(&mut state, &session_id)?
        .catalog
        .as_ref()
        .ok_or_else(stale)?;
    let objects = listed.page(&page_id).ok_or_else(stale)?;
    let selected = objects
        .objects
        .iter()
        .find(|o| o.object_id == object_id)
        .ok_or_else(stale)?;
    let name = selected.name.clone();
    let version = objects.schema_version;
    let current = listed
        .columns
        .as_ref()
        .filter(|p| p.page_id == page_id && p.object_id == object_id);
    let start = offset(
        direction,
        columns_page_id.as_deref(),
        current.map(|p| (p.columns_page_id.as_str(), p.offset, p.has_next)),
        50,
    )?;
    let result = read(&mut state, &session_id, move |file| {
        file.catalog_columns(version, &name, start)
    })
    .await?;
    let page = SqliteCatalogColumns {
        session_id: session_id.clone(),
        page_id,
        object_id,
        columns_page_id: Uuid::new_v4().to_string(),
        schema_version: result.version,
        offset: start,
        has_previous: start != 0,
        has_next: result.has_more,
        columns: result
            .items
            .into_iter()
            .map(|c| SqliteCatalogColumn {
                cid: c.cid,
                name: c.name,
                declared_type: c.declared_type,
                not_null: c.not_null,
                pk_position: c.pk_position,
                kind: match c.kind {
                    catalog::ColumnKind::Ordinary => SqliteColumnKind::Ordinary,
                    catalog::ColumnKind::Hidden => SqliteColumnKind::Hidden,
                    catalog::ColumnKind::GeneratedVirtual => SqliteColumnKind::GeneratedVirtual,
                    catalog::ColumnKind::GeneratedStored => SqliteColumnKind::GeneratedStored,
                },
            })
            .collect(),
    };
    owner(&mut state, &session_id)?
        .catalog
        .as_mut()
        .ok_or_else(stale)?
        .columns = Some(page.clone());
    Ok(page)
}

#[tauri::command]
pub(crate) async fn sqlite_catalog_validate(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    page_id: String,
) -> Result<i32, SqliteCatalogError> {
    let mut state = workbench.state.lock().await;
    let version = owner(&mut state, &session_id)?
        .catalog
        .as_ref()
        .and_then(|listed| listed.page(&page_id))
        .map(|page| page.schema_version)
        .ok_or_else(stale)?;
    read(&mut state, &session_id, move |file| {
        file.validate_catalog_page(version)
    })
    .await
}
