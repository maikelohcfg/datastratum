use datastratum_activity::{Actor, Journal};
use datastratum_application::{
    Activity,
    connection::ConnectionMode,
    mongo::{self, BrowseRequest, BrowseSession, MongoConnection},
};
use datastratum_core::{
    Document, MONGO_MAX_FILTER_BYTES, MONGO_MAX_PAGE_ROWS, MongoDesktopData, MongoDesktopError,
    MongoDesktopPage, MongoEqualityFilter, MongoErrorKind, MongoInspection, MongoPageEnd,
    MongoReadPage, MongoSlot, WorkbenchContext, WorkbenchTarget,
};
use datastratum_mongodb::{Error as DriverError, inspector};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Mutex;
use uuid::Uuid;

fn error(kind: MongoErrorKind, message: impl Into<String>) -> MongoDesktopError {
    MongoDesktopError {
        kind,
        code: None,
        message: message.into(),
    }
}

fn stale() -> MongoDesktopError {
    error(
        MongoErrorKind::Stale,
        "This MongoDB page or session has changed. Reopen the collection or catalog.",
    )
}

fn driver_error(cause: DriverError) -> MongoDesktopError {
    use MongoErrorKind::*;
    let kind = match cause {
        DriverError::Filter => InvalidFilter,
        DriverError::Server(13 | 18) | DriverError::Authentication => PermissionDenied,
        DriverError::Server(50) | DriverError::TimedOut => Timeout,
        DriverError::Server(26) | DriverError::Unavailable | DriverError::CollectionName => {
            Unavailable
        }
        DriverError::Server(43) | DriverError::Interrupted => Stale,
        _ => Read,
    };
    MongoDesktopError {
        kind,
        code: match cause {
            DriverError::Server(code) => Some(code),
            _ => None,
        },
        message: cause.to_string(),
    }
}

fn read_error(cause: mongo::Error) -> MongoDesktopError {
    match cause {
        mongo::Error::Database(cause) => driver_error(cause),
        mongo::Error::DatabaseAndAudit(cause) => {
            let mut error = driver_error(cause);
            error
                .message
                .push_str(" The activity journal could not record the outcome.");
            error
        }
        mongo::Error::Closed => stale(),
        cause => error(MongoErrorKind::Read, cause.to_string()),
    }
}

#[derive(PartialEq, Eq)]
struct Request {
    collection: Option<String>,
    filter: Option<MongoEqualityFilter>,
    limit: u16,
}

impl Request {
    fn new(
        slot: MongoSlot,
        collection: Option<String>,
        filter: Option<MongoEqualityFilter>,
        limit: u16,
    ) -> Result<Self, MongoDesktopError> {
        if !(1..=MONGO_MAX_PAGE_ROWS).contains(&limit) {
            return Err(driver_error(DriverError::PageLimit));
        }
        match (slot, &collection) {
            (MongoSlot::Catalog, None) if filter.is_none() => {}
            (MongoSlot::Collection, Some(name))
                if !name.is_empty() && name.len() <= 255 && !name.contains('\0') => {}
            _ => return Err(driver_error(DriverError::CollectionName)),
        }
        if filter.as_ref().is_some_and(|filter| {
            filter.field.is_empty()
                || filter.field.len() > 255
                || filter.field.contains('\0')
                || filter.value_ejson.len() > MONGO_MAX_FILTER_BYTES
        }) {
            return Err(driver_error(DriverError::Filter));
        }
        Ok(Self {
            collection,
            filter,
            limit,
        })
    }

    fn browse(&self) -> BrowseRequest {
        match &self.collection {
            None => BrowseRequest::Collections,
            Some(collection) => BrowseRequest::Documents {
                collection: collection.clone(),
                filter: self.filter.clone(),
            },
        }
    }
}

struct Page {
    receipt: MongoDesktopPage,
    documents: Vec<Document>,
}

impl Page {
    fn new(
        read: MongoReadPage,
        session_id: &str,
        generation: u32,
    ) -> Result<Self, MongoDesktopError> {
        let (data, documents) = match read {
            MongoReadPage::Collections(page) => (
                MongoDesktopData::Catalog {
                    collections: page.collections,
                    has_more: page.has_more,
                },
                Vec::new(),
            ),
            MongoReadPage::Documents(page) => {
                let summaries = page
                    .documents
                    .iter()
                    .map(inspector::summary)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(driver_error)?;
                (
                    MongoDesktopData::Documents {
                        documents: summaries,
                        end: page.end,
                    },
                    page.documents,
                )
            }
        };
        Ok(Self {
            receipt: MongoDesktopPage {
                session_id: session_id.to_owned(),
                generation,
                page_id: Uuid::new_v4().to_string(),
                data,
            },
            documents,
        })
    }

    fn has_more(&self) -> bool {
        matches!(
            self.receipt.data,
            MongoDesktopData::Catalog { has_more: true, .. }
                | MongoDesktopData::Documents {
                    end: MongoPageEnd::More,
                    ..
                }
        )
    }
}

struct OpenRead {
    request: Request,
    reader: BrowseSession,
    page: Option<Page>,
    previous: Option<String>,
}

impl OpenRead {
    async fn advance(
        &mut self,
        session_id: &str,
        generation: u32,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        let read = self
            .reader
            .page(Actor::Desktop, self.request.limit)
            .await
            .map_err(read_error)?;
        let page = Page::new(read.page, session_id, generation)?;
        let receipt = page.receipt.clone();
        self.previous = self.page.replace(page).map(|last| last.receipt.page_id);
        Ok(receipt)
    }
}

#[derive(Default)]
struct Slot {
    // Kept after close, so a delayed open cannot recreate a dismissed tab.
    generation: u32,
    active: Option<OpenRead>,
}

impl Slot {
    async fn retire(&mut self) -> Result<(), MongoDesktopError> {
        if let Some(read) = self.active.take() {
            read.reader.close().await.map_err(read_error)?;
        }
        Ok(())
    }

    async fn advance(&mut self, session_id: &str) -> Result<MongoDesktopPage, MongoDesktopError> {
        let result = self
            .active
            .as_mut()
            .ok_or_else(stale)?
            .advance(session_id, self.generation)
            .await;
        match result {
            Err(mut error) => {
                if self.retire().await.is_err() {
                    error
                        .message
                        .push_str(" The activity journal could not close the browsing session.");
                }
                Err(error)
            }
            page => page,
        }
    }
}

struct Connected {
    target: WorkbenchTarget,
    client: Mutex<Option<MongoConnection>>,
    activity: Activity,
    catalog: Mutex<Slot>,
    collection: Mutex<Slot>,
    closed: AtomicBool,
}

impl Connected {
    async fn start(mode: ConnectionMode, directory: PathBuf) -> Result<Self, String> {
        let (client, activity) = tokio::task::spawn_blocking(move || {
            let mut create = std::fs::DirBuilder::new();
            create.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                create.mode(0o700);
            }
            create
                .create(&directory)
                .map_err(|_| "Could not open private desktop state.")?;
            let journal = Journal::open(&directory.join("activity.sqlite"))
                .map_err(|_| "Could not open the desktop activity journal.")?;
            let native = mongo::connection_from_environment(mode, Uuid::new_v4())
                .map_err(|cause| cause.to_string())?;
            Ok::<_, String>((native, Activity::new(journal)))
        })
        .await
        .map_err(|_| "The MongoDB connection worker stopped.")??;
        if let Err(cause) = client.verify().await {
            let _ = client.close().await;
            return Err(cause.to_string());
        }
        let database = client.database_name().to_owned();
        let name = std::env::var("DATASTRATUM_CONNECTION_NAME")
            .ok()
            .filter(|v| !v.trim().is_empty() && v.len() <= 96 && !v.chars().any(char::is_control));
        let environment = std::env::var("DATASTRATUM_ENVIRONMENT")
            .ok()
            .filter(|v| matches!(v.as_str(), "Development" | "Staging" | "Production"));
        let target = WorkbenchTarget {
            connection_id: client.identity().to_string(),
            connection_revision: 1,
            environment_launched: true,
            session_id: Uuid::new_v4().to_string(),
            connection_name: name.unwrap_or_else(|| database.clone()),
            environment: environment.unwrap_or_else(|| "Unclassified".into()),
            database,
            schema: String::new(),
            host: client.host().to_owned(),
            port: client.port(),
            engine: "MongoDB".into(),
            transaction: "Idle".into(),
        };
        Ok(Self {
            target,
            client: Mutex::new(Some(client)),
            activity,
            catalog: Mutex::default(),
            collection: Mutex::default(),
            closed: AtomicBool::new(false),
        })
    }

    fn slot(&self, slot: MongoSlot) -> &Mutex<Slot> {
        match slot {
            MongoSlot::Catalog => &self.catalog,
            MongoSlot::Collection => &self.collection,
        }
    }

    fn ensure_open(&self) -> Result<(), MongoDesktopError> {
        if self.closed.load(Ordering::Acquire) {
            Err(stale())
        } else {
            Ok(())
        }
    }
}

enum Status {
    Pending,
    Connected(Arc<Connected>),
    Failed(String),
    ShutDown,
}

pub struct MongoBrowser {
    launch: Option<(ConnectionMode, PathBuf)>,
    state: Mutex<Status>,
}

impl MongoBrowser {
    pub fn new(launch: Option<(ConnectionMode, PathBuf)>) -> Self {
        Self {
            launch,
            state: Mutex::new(Status::Pending),
        }
    }

    pub fn enabled(&self) -> bool {
        self.launch.is_some()
    }

    pub async fn context(&self, retry: bool) -> Result<WorkbenchContext, String> {
        let Some((mode, directory)) = &self.launch else {
            return Ok(WorkbenchContext::Disconnected);
        };
        let mut state = self.state.lock().await;
        let connected = match &*state {
            Status::Connected(current) => current.clone(),
            Status::Failed(message) if !retry => return Err(message.clone()),
            Status::ShutDown => return Ok(WorkbenchContext::Disconnected),
            _ => match Connected::start(*mode, directory.clone()).await {
                Ok(new) => {
                    let connected = Arc::new(new);
                    *state = Status::Connected(connected.clone());
                    connected
                }
                Err(message) => {
                    *state = Status::Failed(message.clone());
                    return Err(message);
                }
            },
        };
        Ok(WorkbenchContext::Connected {
            target: Box::new(connected.target.clone()),
        })
    }

    async fn connection(&self, session_id: &str) -> Result<Arc<Connected>, MongoDesktopError> {
        match &*self.state.lock().await {
            Status::Connected(current) if current.target.session_id == session_id => {
                Ok(current.clone())
            }
            _ => Err(stale()),
        }
    }

    pub(crate) async fn open(
        &self,
        session_id: &str,
        slot: MongoSlot,
        generation: u32,
        collection: Option<String>,
        filter: Option<MongoEqualityFilter>,
        limit: u16,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        let connection = self.connection(session_id).await?;
        let request = Request::new(slot, collection, filter, limit)?;
        let mut slot = connection.slot(slot).lock().await;
        connection.ensure_open()?;
        if generation == 0 || generation < slot.generation {
            return Err(stale());
        }
        if generation == slot.generation {
            let active = slot
                .active
                .as_ref()
                .filter(|read| read.request == request && read.previous.is_none())
                .ok_or_else(stale)?;
            return active
                .page
                .as_ref()
                .map(|page| page.receipt.clone())
                .ok_or_else(stale);
        }
        slot.generation = generation;
        slot.retire().await?;
        let reader = connection
            .client
            .lock()
            .await
            .as_ref()
            .ok_or_else(stale)?
            .browse(request.browse(), connection.activity.clone())
            .await
            .map_err(read_error)?;
        slot.active = Some(OpenRead {
            request,
            reader,
            page: None,
            previous: None,
        });
        let receipt = slot.advance(session_id).await?;
        connection.ensure_open()?;
        Ok(receipt)
    }

    pub(crate) async fn next(
        &self,
        session_id: &str,
        slot: MongoSlot,
        generation: u32,
        page_id: &str,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        let connection = self.connection(session_id).await?;
        let mut slot = connection.slot(slot).lock().await;
        connection.ensure_open()?;
        if generation != slot.generation {
            return Err(stale());
        }
        let active = slot.active.as_ref().ok_or_else(stale)?;
        let page = active.page.as_ref().ok_or_else(stale)?;
        if active.previous.as_deref() == Some(page_id) {
            return Ok(page.receipt.clone());
        }
        if page.receipt.page_id != page_id || !page.has_more() {
            return Err(stale());
        }
        let receipt = slot.advance(session_id).await?;
        connection.ensure_open()?;
        Ok(receipt)
    }

    pub(crate) async fn close(
        &self,
        session_id: &str,
        slot: MongoSlot,
        generation: u32,
    ) -> Result<(), MongoDesktopError> {
        let connection = self.connection(session_id).await?;
        let mut slot = connection.slot(slot).lock().await;
        connection.ensure_open()?;
        if generation == 0 {
            return Err(stale());
        }
        if generation >= slot.generation {
            slot.generation = generation;
            slot.retire().await?;
        }
        Ok(())
    }

    pub(crate) async fn inspect(
        &self,
        session_id: &str,
        generation: u32,
        page_id: &str,
        index: u16,
        field_offset: u32,
    ) -> Result<MongoInspection, MongoDesktopError> {
        let connection = self.connection(session_id).await?;
        let slot = connection.collection.lock().await;
        connection.ensure_open()?;
        if slot.generation != generation {
            return Err(stale());
        }
        let page = slot
            .active
            .as_ref()
            .and_then(|read| read.page.as_ref())
            .filter(|page| page.receipt.page_id == page_id)
            .ok_or_else(stale)?;
        let document = page.documents.get(usize::from(index)).ok_or_else(stale)?;
        let (field_count, fields) =
            inspector::fields(document, field_offset).map_err(driver_error)?;
        Ok(MongoInspection {
            page_id: page_id.to_owned(),
            index,
            canonical_extended_json: document.canonical_extended_json.clone(),
            fields,
            field_count,
            field_offset,
        })
    }

    pub async fn confirms_rendered_object(&self, session_id: &str, collection: &str) -> bool {
        let Ok(connection) = self.connection(session_id).await else {
            return false;
        };
        let slot = connection.catalog.lock().await;
        if connection.ensure_open().is_err() {
            return false;
        }
        let page = slot.active.as_ref().and_then(|read| read.page.as_ref());
        matches!(page.map(|p| &p.receipt.data), Some(MongoDesktopData::Catalog { collections, .. }) if collections.iter().any(|name| name == collection))
    }

    pub async fn shutdown(&self) {
        let connection = {
            let mut state = self.state.lock().await;
            let Status::Connected(current) = std::mem::replace(&mut *state, Status::ShutDown)
            else {
                return;
            };
            current.closed.store(true, Ordering::Release);
            current
        };
        for slot in [&connection.catalog, &connection.collection] {
            if slot.lock().await.retire().await.is_err() {
                eprintln!("The activity journal could not close a MongoDB browsing session.");
            }
        }
        if let Some(client) = connection.client.lock().await.take()
            && client.close().await.is_err()
        {
            eprintln!("The MongoDB client did not finish closing.");
        }
    }
}

#[tauri::command]
pub async fn mongo_open(
    browser: tauri::State<'_, MongoBrowser>,
    session_id: String,
    slot: MongoSlot,
    generation: u32,
    collection: Option<String>,
    filter: Option<MongoEqualityFilter>,
    limit: u16,
) -> Result<MongoDesktopPage, MongoDesktopError> {
    browser
        .open(&session_id, slot, generation, collection, filter, limit)
        .await
}

#[tauri::command]
pub async fn mongo_next(
    browser: tauri::State<'_, MongoBrowser>,
    session_id: String,
    slot: MongoSlot,
    generation: u32,
    page_id: String,
) -> Result<MongoDesktopPage, MongoDesktopError> {
    browser.next(&session_id, slot, generation, &page_id).await
}

#[tauri::command]
pub async fn mongo_close(
    browser: tauri::State<'_, MongoBrowser>,
    session_id: String,
    slot: MongoSlot,
    generation: u32,
) -> Result<(), MongoDesktopError> {
    browser.close(&session_id, slot, generation).await
}

#[tauri::command]
pub async fn mongo_inspect(
    browser: tauri::State<'_, MongoBrowser>,
    session_id: String,
    generation: u32,
    page_id: String,
    index: u16,
    field_offset: u32,
) -> Result<MongoInspection, MongoDesktopError> {
    browser
        .inspect(&session_id, generation, &page_id, index, field_offset)
        .await
}
