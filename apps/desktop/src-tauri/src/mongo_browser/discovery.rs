use super::{MongoBrowser, Request, driver_error, stale};
use crate::database_discovery::{limited, names_page, validate_cursor};
use datastratum_activity::Action;
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    ConnectionDiscoveryPage, DiagramPage, LiveDiagram, MongoDesktopData, MongoErrorKind, MongoSlot,
    OperationState,
};
use uuid::Uuid;

const JOURNAL: &str = "The local activity journal is unavailable for MongoDB database discovery.";

#[tauri::command]
pub async fn mongo_live_diagram(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    page: DiagramPage,
) -> Result<LiveDiagram, String> {
    crate::workbench::live_diagram::check_page(&page)?;
    if page.related_to.is_some() {
        return Err("MongoDB collections have no declared foreign-key relationships.".into());
    }
    let connection = browser
        .connection(&session_id)
        .await
        .map_err(|e| e.message)?;
    let owner = Uuid::parse_str(&connection.target.connection_id).map_err(|_| stale().message)?;
    let client = connection.client.lock().await;
    connection.ensure_open().map_err(|e| e.message)?;
    let mut audit = ReadActivity::open(
        connection.activity.clone(),
        owner,
        connection.target.connection_revision,
    )
    .await
    .map_err(|_| JOURNAL)?;
    audit.begin(Action::Metadata).await.map_err(|_| JOURNAL)?;
    let result = client
        .as_ref()
        .ok_or_else(|| stale().message)?
        .live_diagram(&page)
        .await;
    let observation = if result.is_ok() {
        OperationState::Completed
    } else {
        OperationState::Failed
    };
    let recorded = audit.finish(observation).await;
    let closed = audit.close().await;
    drop(client);
    browser.validate(&connection).await.map_err(|e| e.message)?;
    if recorded.is_err() || closed.is_err() {
        return Err(JOURNAL.into());
    }
    result.map_err(|e| driver_error(e).message)
}

impl MongoBrowser {
    pub(crate) async fn ai_server_scope(
        &self,
        session_id: &str,
        native: Uuid,
        discovery: Option<Option<&str>>,
    ) -> Result<(datastratum_mongodb::CatalogAuthority, Vec<String>), String> {
        let connection = self
            .connection(session_id)
            .await
            .map_err(|error| error.message)?;
        let guard = connection.client.lock().await;
        connection.ensure_open().map_err(|error| error.message)?;
        let client = guard
            .as_ref()
            .filter(|client| client.identity() == native)
            .ok_or_else(|| stale().message)?;
        let origin = client
            .ai_catalog_authority()
            .await
            .map_err(|error| error.to_string())?;
        let databases = if let Some(exact) = discovery {
            let databases = client
                .ai_catalog_databases(exact)
                .await
                .map_err(|error| error.to_string())?;
            if client
                .ai_catalog_authority()
                .await
                .map_err(|error| error.to_string())?
                != origin
            {
                return Err(stale().message);
            }
            databases
        } else {
            Vec::new()
        };
        drop(guard);
        self.validate(&connection)
            .await
            .map_err(|error| error.message)?;
        Ok((origin, databases))
    }

    pub(crate) async fn discover_databases(
        &self,
        session_id: &str,
        after: Option<&str>,
    ) -> Result<ConnectionDiscoveryPage, String> {
        validate_cursor(after, 63)?;
        let connection = self.connection(session_id).await.map_err(|e| e.message)?;
        let owner =
            Uuid::parse_str(&connection.target.connection_id).map_err(|_| stale().message)?;
        let guard = connection.client.lock().await;
        connection.ensure_open().map_err(|e| e.message)?;
        let client = guard.as_ref().ok_or_else(|| stale().message)?;
        let mut audit = ReadActivity::open(
            connection.activity.clone(),
            owner,
            connection.target.connection_revision,
        )
        .await
        .map_err(|_| JOURNAL)?;
        audit.begin(Action::Metadata).await.map_err(|_| JOURNAL)?;
        let result = client.discover_databases(after).await;
        let observation = if result.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let recorded = audit.finish(observation).await;
        let closed = audit.close().await;
        drop(guard);
        self.validate(&connection).await.map_err(|e| e.message)?;
        match result {
            Ok(names) if recorded.is_ok() && closed.is_ok() => Ok(names_page(names)),
            Ok(_) => Err(JOURNAL.into()),
            Err(cause) => {
                let error = driver_error(cause);
                if recorded.is_err() || closed.is_err() {
                    return Err(format!("{} {JOURNAL}", error.message));
                }
                if error.kind == MongoErrorKind::PermissionDenied || error.code == Some(59) {
                    return Ok(limited(&connection.target.database, after, error.message));
                }
                Err(error.message)
            }
        }
    }

    pub(crate) async fn discover_collections(
        &self,
        session_id: &str,
        after: Option<&str>,
    ) -> Result<ConnectionDiscoveryPage, String> {
        validate_cursor(after, 36)?;
        let page = self.page.load(std::sync::atomic::Ordering::SeqCst);
        let connection = self.connection(session_id).await.map_err(|e| e.message)?;
        let mut slot = connection.discovery_catalog.lock().await;
        let result = if let Some(page_id) = after {
            let generation = slot.generation;
            slot.next(&connection, session_id, generation, page_id)
                .await
        } else {
            let generation = slot
                .generation
                .checked_add(1)
                .ok_or_else(|| stale().message)?;
            let request = Request::new(
                MongoSlot::Catalog,
                None,
                None,
                crate::database_discovery::NAME_PAGE_SIZE as u16,
            )
            .map_err(|e| e.message)?;
            // A catalog page is a browse read with its own time limits.
            slot.begin(
                &connection,
                session_id,
                generation,
                request,
                "",
                datastratum_mongodb::keyset::Stop::Bounded,
                page,
            )
            .await
        };
        drop(slot);
        self.validate(&connection).await.map_err(|e| e.message)?;
        let page = match result {
            Ok(page) => page,
            Err(error) if error.kind == MongoErrorKind::PermissionDenied => {
                return Ok(limited("", after, error.message));
            }
            Err(error) => return Err(error.message),
        };
        let MongoDesktopData::Catalog {
            collections,
            has_more,
        } = page.data
        else {
            return Err(stale().message);
        };
        Ok(ConnectionDiscoveryPage {
            names: collections,
            next: has_more.then_some(page.page_id),
            limited: false,
            message: None,
        })
    }
}
