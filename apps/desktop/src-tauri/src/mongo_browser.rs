pub mod aggregation;
pub(crate) mod discovery;
pub mod editing;
pub mod grid;
mod movement;
pub mod validator;
use crate::activity::journal;
use crate::profiles::Profiles;
use crate::workspaces::held::{Held, Ledger};
use datastratum_activity::Actor;
use datastratum_application::{
    Activity,
    connection::ConnectionMode,
    mongo::{self, Bound, BrowseRequest, BrowseSession, GridReader, GridWindow, MongoConnection},
};
use datastratum_core::MongoTurn;
use datastratum_core::{
    Document, MONGO_MAX_FILTER_BYTES, MONGO_MAX_PAGE_ROWS, MongoDesktopData, MongoDesktopError,
    MongoDesktopPage, MongoEqualityFilter, MongoErrorKind, MongoGridQuery, MongoInspection,
    MongoPageEnd, MongoReadPage, MongoSlot, WorkbenchContext, WorkbenchTarget,
};
use datastratum_core::{ProfileEnvironment, ProfileFields};
use datastratum_mongodb::{Error as DriverError, inspector, keyset::Stop};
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
        DriverError::Filter
        | DriverError::Sort
        | DriverError::SortArray
        | DriverError::Validator
        | DriverError::GroupField => InvalidFilter,
        DriverError::Server(13 | 18) | DriverError::Authentication => PermissionDenied,
        DriverError::Server(50) | DriverError::TimedOut => Timeout,
        DriverError::Server(26)
        | DriverError::Unavailable
        | DriverError::CollectionName
        | DriverError::NotCollection => Unavailable,
        DriverError::Server(43) | DriverError::Interrupted | DriverError::AggregateUsed => Stale,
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

/// Whether a read ended because the user cancelled it, and not with a server error that
/// happened to arrive after the cancel.
fn stopped(cause: &mongo::Error, cancelled: &AtomicBool) -> bool {
    matches!(cause, mongo::Error::Database(cause) if cause.cancelled())
        && cancelled.load(Ordering::Acquire)
}

/// The problem a failed read reports, with the server's code when it gave one.
fn problem(error: &MongoDesktopError) -> String {
    match error.code {
        Some(code) => format!("{} · Server code {code}", error.message),
        None => error.message.clone(),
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
    query: Option<MongoGridQuery>,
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
            query: None,
            limit,
        })
    }

    fn browse(&self) -> BrowseRequest {
        match (&self.collection, &self.query) {
            (None, _) => BrowseRequest::Collections,
            (Some(collection), Some(query)) => BrowseRequest::GridDocuments {
                collection: collection.clone(),
                filter: self.filter.clone(),
                query: query.clone(),
            },
            (Some(collection), None) => BrowseRequest::Documents {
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
                        has_previous: false,
                        from_end: false,
                        row_start: None,
                        row_count: None,
                        estimate: None,
                        count_problem: None,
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

/// A forward catalog cursor, or a collection read by key in both directions.
enum Reader {
    Browse(Box<BrowseSession>),
    Grid(Box<Keyed>),
}

/// Where the current collection page sits in the current order.
struct Keyed {
    reader: GridReader,
    first: Option<Bound>,
    last: Option<Bound>,
    start: Option<u64>,
    count: Option<u64>,
    /// Why the automatic count failed, shown until the next count.
    count_problem: Option<String>,
    estimate: Option<u64>,
    has_next: bool,
    has_previous: bool,
    from_end: bool,
    page_rows: u64,
}

impl Reader {
    fn lease(&self) -> Arc<datastratum_activity::SessionLease> {
        match self {
            Reader::Browse(reader) => reader.lease(),
            Reader::Grid(keyed) => keyed.reader.lease(),
        }
    }
    async fn close(self) -> Result<(), mongo::Error> {
        match self {
            Reader::Browse(reader) => reader.close().await,
            Reader::Grid(keyed) => keyed.reader.close().await,
        }
    }
}

/// Unfiltered collections up to this many documents in their metadata are counted on opening.
const AUTO_COUNT_DOCUMENTS: u64 = 100_000;

struct OpenRead {
    request: Request,
    reader: Reader,
    page: Option<Page>,
    previous: Option<String>,
}

impl OpenRead {
    async fn advance(
        &mut self,
        session_id: &str,
        generation: u32,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        let Reader::Browse(reader) = &mut self.reader else {
            let opening = self.page.is_none();
            let page = self
                .turn(session_id, generation, MongoTurn::Next, comment, stop)
                .await;
            // A cancelled first read has no page to keep: the person can open it again.
            if opening && self.page.is_none() && stop.flag().load(Ordering::Acquire) {
                return Err(error(
                    MongoErrorKind::Read,
                    "Opening the collection was cancelled. Open it again to retry.",
                ));
            }
            return page;
        };
        let read = reader
            .page(Actor::Desktop, self.request.limit)
            .await
            .map_err(read_error)?;
        let page = Page::new(read.page, session_id, generation)?;
        let receipt = page.receipt.clone();
        self.previous = self.page.replace(page).map(|last| last.receipt.page_id);
        Ok(receipt)
    }

    /// One step through the collection by key. A cancelled read keeps the current page.
    async fn turn(
        &mut self,
        session_id: &str,
        generation: u32,
        turn: MongoTurn,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        let cancelled = stop.flag();
        let limit = self.request.limit;
        let current = self.page.as_ref().map(|page| page.documents.len() as u64);
        let Reader::Grid(keyed) = &mut self.reader else {
            return Err(stale());
        };
        let comment = if comment.is_empty() {
            format!("datastratum:{}", Uuid::new_v4())
        } else {
            comment.to_owned()
        };
        if turn == MongoTurn::Count {
            match keyed.reader.count(Actor::Desktop, &comment, stop).await {
                Ok(count) => {
                    keyed.count = Some(count);
                    keyed.count_problem = None;
                }
                Err(cause) if stopped(&cause, cancelled) => {}
                Err(cause) => return Err(read_error(cause)),
            }
            let page = self.page.as_mut().ok_or_else(stale)?;
            page.receipt.data = keyed.data(
                std::mem::take(match &mut page.receipt.data {
                    MongoDesktopData::Documents { documents, .. } => documents,
                    MongoDesktopData::Catalog { .. } => return Err(stale()),
                }),
                page_end(&page.receipt.data),
            );
            return Ok(page.receipt.clone());
        }
        let (window, start) = match (&turn, current) {
            (MongoTurn::First, _) | (_, None) => (GridWindow::First, Some(0)),
            (MongoTurn::Next, Some(rows)) if keyed.has_next => (
                GridWindow::After(keyed.last.clone().ok_or_else(stale)?),
                keyed.start.map(|start| start + rows),
            ),
            (MongoTurn::Previous, _) if keyed.has_previous => (
                GridWindow::Before(keyed.first.clone().ok_or_else(stale)?),
                keyed.start,
            ),
            (MongoTurn::Last, _) => (GridWindow::Last, None),
            (MongoTurn::Refresh, _) => match &keyed.first {
                Some(first) => (GridWindow::From(first.clone()), keyed.start),
                None => (GridWindow::First, Some(0)),
            },
            (MongoTurn::Key(text), _) => (
                GridWindow::Key(
                    datastratum_mongodb::keyset::key_value(text).map_err(driver_error)?,
                ),
                None,
            ),
            // Next at the end or Previous at the start keeps the current page.
            _ => {
                return self
                    .page
                    .as_ref()
                    .map(|p| p.receipt.clone())
                    .ok_or_else(stale);
            }
        };
        let read = match keyed
            .reader
            .page(Actor::Desktop, &window, limit, &comment, stop)
            .await
        {
            Ok(read) => read,
            Err(cause) if stopped(&cause, cancelled) => {
                return self
                    .page
                    .as_ref()
                    .map(|p| p.receipt.clone())
                    .ok_or_else(stale);
            }
            Err(cause) => return Err(read_error(cause)),
        };
        let backwards = matches!(window, GridWindow::Before(_) | GridWindow::Last);
        // Previous past the first document shows the first page instead of an empty one.
        if backwards && read.documents.is_empty() && turn == MongoTurn::Previous {
            return Box::pin(self.turn(session_id, generation, MongoTurn::First, &comment, stop))
                .await;
        }
        let start = match (&turn, start) {
            (MongoTurn::Previous, Some(old)) => {
                Some(old.saturating_sub(read.documents.len() as u64))
            }
            _ if backwards && !read.has_previous => Some(0),
            (_, start) => start,
        };
        keyed.first = read.first;
        keyed.last = read.last;
        keyed.has_next = read.has_next;
        keyed.has_previous = read.has_previous;
        keyed.start = start;
        keyed.from_end = start.is_none() && turn == MongoTurn::Last;
        if current.is_none() || turn == MongoTurn::Refresh {
            // The metadata size bounds a filtered count too, so small collections are
            // counted exactly at once. A cancelled count leaves the page without one; any
            // other failure is reported with the page.
            let size = keyed.reader.estimate().await;
            keyed.estimate = size.filter(|_| !keyed.reader.filtered());
            keyed.count = None;
            keyed.count_problem = None;
            if size.is_some_and(|size| size <= AUTO_COUNT_DOCUMENTS) {
                match keyed.reader.count(Actor::Desktop, &comment, stop).await {
                    Ok(count) => keyed.count = Some(count),
                    Err(cause) if stopped(&cause, cancelled) => {}
                    Err(cause) => keyed.count_problem = Some(problem(&read_error(cause))),
                }
            }
        }
        let summaries = read
            .documents
            .iter()
            .map(inspector::summary)
            .collect::<Result<Vec<_>, _>>()
            .map_err(driver_error)?;
        let data = keyed.data(summaries, read.end);
        let page = Page {
            receipt: MongoDesktopPage {
                session_id: session_id.to_owned(),
                generation,
                page_id: Uuid::new_v4().to_string(),
                data,
            },
            documents: read.documents,
        };
        let receipt = page.receipt.clone();
        self.previous = self.page.replace(page).map(|last| last.receipt.page_id);
        Ok(receipt)
    }
}

fn page_end(data: &MongoDesktopData) -> MongoPageEnd {
    match data {
        MongoDesktopData::Documents { end, .. } => *end,
        MongoDesktopData::Catalog { .. } => MongoPageEnd::Exhausted,
    }
}

impl Keyed {
    /// A page read from the end gets its position once the count is known.
    fn place(&mut self) {
        if let (true, Some(count)) = (self.from_end && !self.has_next, self.count) {
            self.from_end = false;
            self.start = Some(count.saturating_sub(self.page_rows));
        }
    }

    fn data(
        &mut self,
        documents: Vec<datastratum_core::MongoDocumentSummary>,
        end: MongoPageEnd,
    ) -> MongoDesktopData {
        self.page_rows = documents.len() as u64;
        self.place();
        MongoDesktopData::Documents {
            documents,
            end,
            has_previous: self.has_previous,
            from_end: self.from_end,
            row_start: self.start.and_then(|start| u32::try_from(start).ok()),
            row_count: self.count.map(|count| count.to_string()),
            estimate: self.estimate.map(|estimate| estimate.to_string()),
            count_problem: self.count_problem.clone(),
        }
    }
}

#[derive(Default)]
struct Slot {
    // Kept after close, so a delayed open cannot recreate a dismissed tab.
    generation: u32,
    active: Option<OpenRead>,
    /// The window page whose open started `active`; see `MongoBrowser::release_reads`.
    page: u64,
}

impl Slot {
    #[allow(clippy::too_many_arguments)]
    async fn begin(
        &mut self,
        connection: &Connected,
        session_id: &str,
        generation: u32,
        request: Request,
        comment: &str,
        stop: Stop<'_>,
        page: u64,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        connection.ensure_open()?;
        if generation == 0 || generation < self.generation {
            return Err(stale());
        }
        if generation == self.generation {
            let active = self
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
        self.generation = generation;
        self.page = page;
        self.retire().await?;
        // The grid pages by `_id`, which only a plain collection keeps unique. The check
        // runs without the client lock, which Cancel and close of other reads need.
        if let Some(collection) = &request.collection {
            if stop.flag().load(Ordering::Acquire) {
                return Err(error(
                    MongoErrorKind::Read,
                    "Opening the collection was cancelled. Open it again to retry.",
                ));
            }
            let check = {
                let guard = connection.client.lock().await;
                guard.as_ref().ok_or_else(stale)?.refuse_views(collection)
            };
            check.await.map_err(driver_error)?;
        }
        let guard = connection.client.lock().await;
        let client = guard.as_ref().ok_or_else(stale)?;
        let reader = match &request.collection {
            // Collection documents are read by key so Previous and Last need no cursor.
            Some(collection) => Reader::Grid(Box::new(Keyed {
                reader: client
                    .grid(
                        collection,
                        request.filter.as_ref(),
                        request.query.as_ref(),
                        connection.activity.clone(),
                    )
                    .await
                    .map_err(read_error)?,
                first: None,
                last: None,
                start: Some(0),
                count: None,
                count_problem: None,
                estimate: None,
                has_next: false,
                has_previous: false,
                from_end: false,
                page_rows: 0,
            })),
            None => Reader::Browse(Box::new(
                client
                    .browse(request.browse(), connection.activity.clone())
                    .await
                    .map_err(read_error)?,
            )),
        };
        drop(guard);
        self.active = Some(OpenRead {
            request,
            reader,
            page: None,
            previous: None,
        });
        self.advance(session_id, comment, stop).await
    }

    async fn next(
        &mut self,
        connection: &Connected,
        session_id: &str,
        generation: u32,
        page_id: &str,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        connection.ensure_open()?;
        if generation != self.generation {
            return Err(stale());
        }
        let active = self.active.as_ref().ok_or_else(stale)?;
        let page = active.page.as_ref().ok_or_else(stale)?;
        if active.previous.as_deref() == Some(page_id) {
            return Ok(page.receipt.clone());
        }
        if page.receipt.page_id != page_id || !page.has_more() {
            return Err(stale());
        }
        // No token reaches this step, so a collection read keeps its time limits.
        self.advance(session_id, "", Stop::Bounded).await
    }

    async fn turn(
        &mut self,
        session_id: &str,
        generation: u32,
        page_id: &str,
        turn: MongoTurn,
        comment: &str,
        cancelled: &AtomicBool,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        if generation != self.generation {
            return Err(stale());
        }
        let active = self.active.as_mut().ok_or_else(stale)?;
        if active
            .page
            .as_ref()
            .is_none_or(|page| page.receipt.page_id != page_id)
        {
            return Err(stale());
        }
        let generation = self.generation;
        let result = active
            .turn(
                session_id,
                generation,
                turn,
                comment,
                Stop::Cancel(cancelled),
            )
            .await;
        // A keyed read holds no server cursor, so a failed step keeps the current page.
        // Only a stale read is retired.
        if let Err(mut error) = result {
            if error.kind == MongoErrorKind::Stale && self.retire().await.is_err() {
                error
                    .message
                    .push_str(" The activity journal could not close the browsing session.");
            }
            return Err(error);
        }
        result
    }

    async fn retire(&mut self) -> Result<(), MongoDesktopError> {
        if let Some(read) = self.active.take() {
            read.reader.close().await.map_err(read_error)?;
        }
        Ok(())
    }

    async fn advance(
        &mut self,
        session_id: &str,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        let result = self
            .active
            .as_mut()
            .ok_or_else(stale)?
            .advance(session_id, self.generation, comment, stop)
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
    discovery_catalog: Mutex<Slot>,
    collection: Mutex<Slot>,
    edits: Mutex<editing::Edits>,
    grid: Mutex<grid::Reviews>,
    validators: Mutex<validator::Validator>,
    aggregations: Mutex<aggregation::Runs>,
    closed: AtomicBool,
    profile: Option<(Profiles, (Uuid, u32))>,
    /// The collection reads and counts that are running or waiting for their slot, so
    /// Cancel can reach each of them without waiting for the slot.
    running: std::sync::Mutex<Reads>,
}

/// Early cancels kept for reads that have not registered yet; a finished read never
/// claims one, so only the latest few are kept.
const EARLY_CANCELS: usize = 8;

/// Every registered collection read, by token, and the cancels that arrived before
/// their read registered.
#[derive(Default)]
struct Reads {
    running: Vec<(Uuid, Arc<AtomicBool>)>,
    early: std::collections::VecDeque<Uuid>,
}

/// A registered read, removed from the registry when it ends, even by a panic.
struct Registered<'a> {
    reads: &'a std::sync::Mutex<Reads>,
    token: Uuid,
    flag: Arc<AtomicBool>,
}

impl<'a> Registered<'a> {
    fn new(reads: &'a std::sync::Mutex<Reads>, token: Uuid) -> Result<Self, MongoDesktopError> {
        let flag = reads.lock().map_err(|_| stale())?.register(token);
        Ok(Self { reads, token, flag })
    }

    /// Stops a read whose window page was replaced after it was sent: the replaced page's
    /// release may have run before it registered.
    fn stop_if_replaced(&self, current: &std::sync::atomic::AtomicU64, page: u64) {
        if current.load(Ordering::SeqCst) != page {
            self.flag.store(true, Ordering::Release);
        }
    }
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        let mut reads = match self.reads.lock() {
            Ok(reads) => reads,
            Err(poisoned) => poisoned.into_inner(),
        };
        reads.finish(self.token, &self.flag);
    }
}

impl Reads {
    /// Registers a read. Its flag is already set when its Cancel arrived first.
    fn register(&mut self, token: Uuid) -> Arc<AtomicBool> {
        let early = self.early.iter().position(|t| *t == token);
        let flag = Arc::new(AtomicBool::new(early.is_some()));
        if let Some(early) = early {
            self.early.remove(early);
        }
        self.running.push((token, flag.clone()));
        flag
    }
    /// Removes this read's own entry, and no other.
    fn finish(&mut self, token: Uuid, flag: &Arc<AtomicBool>) {
        self.running
            .retain(|(t, f)| !(*t == token && Arc::ptr_eq(f, flag)));
    }
    /// Sets the flags of the reads `token` names (every read when None) and returns
    /// their tokens. A token that has not registered is kept as an early cancel.
    fn stop(&mut self, token: Option<Uuid>) -> Vec<Uuid> {
        let mut found = vec![];
        for (t, flag) in &self.running {
            if token.is_none_or(|token| token == *t) {
                flag.store(true, Ordering::Release);
                if !found.contains(t) {
                    found.push(*t);
                }
            }
        }
        if let Some(token) = token
            && found.is_empty()
            && !self.early.contains(&token)
        {
            if self.early.len() >= EARLY_CANCELS {
                self.early.pop_front();
            }
            self.early.push_back(token);
        }
        found
    }
    fn holds(&self, token: Uuid) -> bool {
        self.running.iter().any(|(t, _)| *t == token)
    }
}

impl Connected {
    async fn start(mode: ConnectionMode, directory: PathBuf) -> Result<Self, String> {
        let activity = journal(directory).await?;
        let client = tokio::task::spawn_blocking(move || {
            mongo::connection_from_environment(mode, Uuid::new_v4())
                .map_err(|cause| cause.to_string())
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
        Ok(Self::new(
            client,
            activity,
            name.unwrap_or(database),
            environment.unwrap_or_else(|| "Unclassified".into()),
            None,
        ))
    }

    fn new(
        client: MongoConnection,
        activity: Activity,
        name: String,
        environment: String,
        profile: Option<(Profiles, (Uuid, u32))>,
    ) -> Self {
        let target = WorkbenchTarget {
            mysql_identity: None,
            mysql_username: None,
            key_username: None,
            connection_id: client.identity().to_string(),
            connection_revision: profile.as_ref().map_or(1, |(_, owner)| owner.1),
            environment_launched: profile.is_none(),
            session_id: Uuid::new_v4().to_string(),
            connection_name: name,
            environment,
            database: client.database_name().to_owned(),
            schema: String::new(),
            host: client.host().to_owned(),
            port: client.port(),
            engine: "MongoDB".into(),
            transaction: "Idle".into(),
        };
        // No server version is read for MongoDB.
        crate::usage_statistics::connected(datastratum_core::UsageEngine::Mongodb, None);
        Self {
            target,
            client: Mutex::new(Some(client)),
            activity,
            catalog: Mutex::default(),
            discovery_catalog: Mutex::default(),
            collection: Mutex::default(),
            edits: Mutex::default(),
            grid: Mutex::default(),
            validators: Mutex::default(),
            aggregations: Mutex::default(),
            closed: AtomicBool::new(false),
            profile,
            running: std::sync::Mutex::default(),
        }
    }

    /// Stops collection reads and counts on the server: the one with this token, or
    /// every registered one when `token` is None. The flags are set at once, so a read
    /// still waiting for its slot ends before it reaches the server. A read may also be
    /// between its flag check and the server, so the server-side stop is retried
    /// briefly until each read is stopped or has ended. A token that has not registered
    /// yet is kept, and its read is cancelled when it registers.
    async fn stop_read(&self, token: Option<Uuid>) -> Result<(), MongoDesktopError> {
        let left = self.running.lock().map_err(|_| stale())?.stop(token);
        self.kill(left).await
    }

    /// Stops these reads on the server, whose flags are already set; see `stop_read`.
    async fn kill(&self, mut left: Vec<Uuid>) -> Result<(), MongoDesktopError> {
        for _ in 0..50 {
            if left.is_empty() {
                break;
            }
            let mut still = vec![];
            for found in left {
                let stopped = {
                    let client = self.client.lock().await;
                    let Some(client) = client.as_ref() else {
                        return Ok(());
                    };
                    client
                        .cancel(&format!("datastratum:{found}"))
                        .await
                        .map_err(driver_error)?
                };
                let holds = self.running.lock().is_ok_and(|r| r.holds(found));
                if stopped == 0 && holds {
                    still.push(found);
                }
            }
            left = still;
            if !left.is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
        Ok(())
    }

    async fn close(&self) -> Result<(), String> {
        self.closed.store(true, Ordering::Release);
        // A running collection read holds its slot: stop it so closing does not wait for it.
        let _ = self.stop_read(None).await;
        aggregation::finish_on_close(self).await?;
        if !self.edits.lock().await.flush().await {
            return Err("The last document write is waiting to be recorded. The workbench will retry closing its session.".into());
        }
        if !self.grid.lock().await.flush().await {
            return Err("The last document grid write is waiting to be recorded.".into());
        }
        self.validators
            .lock()
            .await
            .flush()
            .await
            .map_err(|fault| fault.message)?;
        let mut clean = true;
        for slot in [&self.catalog, &self.discovery_catalog, &self.collection] {
            clean &= slot.lock().await.retire().await.is_ok();
        }
        if let Some(client) = self.client.lock().await.take() {
            client.close().await.map_err(|e| e.to_string())?;
        }
        if clean {
            Ok(())
        } else {
            Err("The activity journal could not close a MongoDB browsing session.".into())
        }
    }

    fn slot(&self, slot: MongoSlot) -> &Mutex<Slot> {
        match slot {
            MongoSlot::Catalog => &self.catalog,
            MongoSlot::Collection => &self.collection,
        }
    }

    async fn lock_for_page_change(
        &self,
        slot: MongoSlot,
    ) -> Result<tokio::sync::MutexGuard<'_, Slot>, MongoDesktopError> {
        let guard = self.slot(slot).lock().await;
        // A page can retire its journal lease. Persist any write result observed
        // on that lease before allowing the reader to advance or close.
        if slot == MongoSlot::Collection && !self.edits.lock().await.flush().await {
            return Err(error(
                MongoErrorKind::Unavailable,
                "The last document write could not be recorded in the local journal.",
            ));
        }
        Ok(guard)
    }

    fn ensure_open(&self) -> Result<(), MongoDesktopError> {
        if self.closed.load(Ordering::Acquire) {
            Err(stale())
        } else {
            Ok(())
        }
    }

    async fn current_revision(&self) -> Result<bool, MongoDesktopError> {
        self.ensure_open()?;
        if let Some((profiles, owner)) = &self.profile {
            let owner = *owner;
            return profiles
                .run(move |r| r.current_revision(owner))
                .await
                .map_err(|_| {
                    error(
                        MongoErrorKind::Read,
                        "The saved MongoDB profile revision could not be verified.",
                    )
                });
        }
        Ok(true)
    }
}

enum Status {
    Pending,
    Connected(Arc<Connected>),
    Closing {
        connection: Arc<Connected>,
        profile_changed: bool,
    },
    Failed(String),
    Disconnected,
    ProfileChanged,
    ShutDown,
}

pub struct MongoBrowser {
    launch: Option<(ConnectionMode, PathBuf)>,
    state: Mutex<Status>,
    /// What the browser held when its state lock was last released.
    held: Ledger,
    recovery: Arc<Mutex<editing::Recovery>>,
    /// Serialize a window's engine selection with a lazy launcher connection or retry.
    pub route: Mutex<()>,
    /// The page of this workspace's window that collection reads belong to, advanced
    /// when the window's page is replaced.
    page: std::sync::atomic::AtomicU64,
    /// The connection as of the last release of the state lock, so a replaced page's
    /// reads can be stopped without taking it.
    published: std::sync::Mutex<std::sync::Weak<Connected>>,
}

/// The document browser's state lock. Releasing it publishes what the browser holds.
struct MongoGuard<'a> {
    guard: tokio::sync::MutexGuard<'a, Status>,
    browser: &'a MongoBrowser,
}

impl Drop for MongoGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut published) = self.browser.published.lock() {
            *published = match &*self.guard {
                Status::Connected(c) | Status::Closing { connection: c, .. } => Arc::downgrade(c),
                _ => std::sync::Weak::new(),
            };
        }
        self.browser.held.set(match &*self.guard {
            Status::Connected(c) | Status::Closing { connection: c, .. } => Held::connection(
                c.target.connection_id.clone(),
                c.target.connection_revision,
                c.target.session_id.clone(),
                !c.target.environment_launched,
            ),
            Status::Pending if self.browser.launch.is_some() => Held::launching(),
            _ => Held::default(),
        });
    }
}

impl std::ops::Deref for MongoGuard<'_> {
    type Target = Status;
    fn deref(&self) -> &Status {
        &self.guard
    }
}

impl std::ops::DerefMut for MongoGuard<'_> {
    fn deref_mut(&mut self) -> &mut Status {
        &mut self.guard
    }
}

impl MongoBrowser {
    async fn lock(&self) -> MongoGuard<'_> {
        MongoGuard {
            guard: self.state.lock().await,
            browser: self,
        }
    }

    /// What this browser held when its state lock was last released. Reading it never
    /// waits on the document server.
    pub(crate) fn held(&self) -> Held {
        self.held.get()
    }

    /// Holds the state lock, as a slow close or connect would, for exit tests.
    #[cfg(test)]
    pub(crate) async fn hold_state(&self) -> impl Sized + '_ {
        self.lock().await
    }

    /// Stops the server operations of the read with this token and says how many were
    /// still running, without the state lock, for exit tests.
    #[cfg(test)]
    pub(crate) async fn running_on_server(&self, token: Uuid) -> usize {
        let connection = self.published.lock().unwrap().upgrade().unwrap();
        let client = connection.client.lock().await;
        client
            .as_ref()
            .unwrap()
            .cancel(&format!("datastratum:{token}"))
            .await
            .unwrap()
    }

    /// Publish a record as if a connection had committed it, for registry tests.
    #[cfg(test)]
    pub(crate) fn publish_for_test(&self, held: Held) {
        self.held.set(held);
    }

    async fn finish_close(state: &mut Status) -> Result<(), String> {
        if let Status::Closing {
            connection,
            profile_changed,
        } = state
        {
            connection.close().await?;
            *state = if *profile_changed {
                Status::ProfileChanged
            } else {
                Status::Disconnected
            };
        }
        Ok(())
    }
    pub fn new(launch: Option<(ConnectionMode, PathBuf)>) -> Self {
        let held = Ledger::default();
        if launch.is_some() {
            held.set(Held::launching());
        }
        Self {
            launch,
            state: Mutex::new(Status::Pending),
            held,
            recovery: Arc::default(),
            route: Mutex::new(()),
            page: Default::default(),
            published: Default::default(),
        }
    }

    /// Release the collection reads that this workspace's window started before its page
    /// was replaced, for `workbench_windows::page_loaded`. Their stop flags are set before
    /// this returns, without waiting for any lock; the future stops them on the server
    /// and closes the reads the old page left open. Reads the new page starts are kept.
    pub(crate) fn release_reads(
        &self,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send + use<> {
        // Advanced first: a read of the old page that registers after the stops below
        // finds the page moved and starts stopped.
        let replaced = self.page.fetch_add(1, Ordering::SeqCst) + 1;
        let connection = self.published.lock().ok().and_then(|c| c.upgrade());
        let stopped = connection
            .as_ref()
            .and_then(|c| c.running.lock().ok().map(|mut reads| reads.stop(None)));
        async move {
            let Some(connection) = connection else {
                return Ok(());
            };
            let killed = connection
                .kill(stopped.unwrap_or_default())
                .await
                .map_err(|e| e.message);
            // A connection that is closing keeps its readers until its own close has
            // recorded the last write results.
            if connection.closed.load(Ordering::Acquire) {
                return killed;
            }
            let mut clean = true;
            {
                let mut slot = connection.discovery_catalog.lock().await;
                if slot.page < replaced {
                    clean &= slot.retire().await.is_ok();
                }
            }
            for kind in [MongoSlot::Catalog, MongoSlot::Collection] {
                // As on Close: a collection reader closes only after any write result
                // observed on its lease is recorded; if that fails, it stays open.
                let Ok(mut slot) = connection.lock_for_page_change(kind).await else {
                    clean = false;
                    continue;
                };
                if slot.page < replaced {
                    clean &= slot.retire().await.is_ok();
                }
            }
            killed?;
            if clean {
                Ok(())
            } else {
                Err("The activity journal could not close a MongoDB browsing session.".into())
            }
        }
    }

    pub async fn context(&self, retry: bool) -> Result<Option<WorkbenchContext>, String> {
        let mut state = self.lock().await;
        Self::finish_close(&mut state).await?;
        let connected = match &*state {
            Status::Connected(current) => current.clone(),
            Status::Failed(message) if !retry => return Err(message.clone()),
            Status::ProfileChanged => {
                return Ok(Some(WorkbenchContext::ProfileClosed { changed: true }));
            }
            Status::Disconnected | Status::ShutDown => return Ok(None),
            _ => {
                let Some((mode, directory)) = &self.launch else {
                    return Ok(None);
                };
                match Connected::start(*mode, directory.clone()).await {
                    Ok(new) => {
                        let connected = Arc::new(new);
                        *state = Status::Connected(connected.clone());
                        connected
                    }
                    Err(message) => {
                        *state = Status::Failed(message.clone());
                        return Err(message);
                    }
                }
            }
        };
        drop(state);
        if let Err(fault) = self.validate(&connected).await {
            if fault.kind != MongoErrorKind::Stale {
                return Err(fault.message);
            }
            return Ok(if matches!(*self.lock().await, Status::ProfileChanged) {
                Some(WorkbenchContext::ProfileClosed { changed: true })
            } else {
                None
            });
        }
        Ok(Some(WorkbenchContext::Connected {
            target: Box::new(connected.target.clone()),
        }))
    }

    async fn validate(&self, connection: &Arc<Connected>) -> Result<(), MongoDesktopError> {
        if !connection.current_revision().await? {
            let mut state = self.lock().await;
            if matches!(&*state, Status::Connected(open) if Arc::ptr_eq(open, connection)) {
                connection.closed.store(true, Ordering::Release);
                *state = Status::Closing {
                    connection: connection.clone(),
                    profile_changed: true,
                };
                Self::finish_close(&mut state)
                    .await
                    .map_err(|e| error(MongoErrorKind::Read, e))?;
            }
            return Err(stale());
        }
        connection.ensure_open()
    }

    async fn connection(&self, session_id: &str) -> Result<Arc<Connected>, MongoDesktopError> {
        let current = match &*self.lock().await {
            Status::Connected(current) if current.target.session_id == session_id => {
                current.clone()
            }
            _ => return Err(stale()),
        };
        self.validate(&current).await?;
        Ok(current)
    }

    /// Whether a connection (with `None`) or this saved profile is open, as of the last
    /// committed state. It never waits on the document server.
    pub async fn has_active(&self, profile: Option<Uuid>) -> bool {
        self.held().has_active(profile)
    }

    /// Capture the established browser identity without opening a catalog socket or a vault item.
    pub(crate) async fn ai_catalog_binding(
        &self,
        session_id: &str,
    ) -> Option<(WorkbenchTarget, Profiles, Uuid, String)> {
        let connected = match &*self.lock().await {
            Status::Connected(current) if current.target.session_id == session_id => {
                current.clone()
            }
            _ => return None,
        };
        connected.ensure_open().ok()?;
        let client = connected.client.lock().await;
        let client = client.as_ref()?;
        Some((
            connected.target.clone(),
            connected.profile.as_ref()?.0.clone(),
            client.identity(),
            client.database_user().to_owned(),
        ))
    }

    pub(crate) async fn open_ai_catalog(
        &self,
        session_id: &str,
        native: Uuid,
    ) -> Result<datastratum_mongodb::movement::Independent, String> {
        let connected = self
            .connection(session_id)
            .await
            .map_err(|error| error.message)?;
        let client = connected.client.lock().await;
        let current = client
            .as_ref()
            .filter(|client| client.identity() == native)
            .ok_or_else(|| stale().message)?;
        connected.ensure_open().map_err(|error| error.message)?;
        current
            .movement_verifier()
            .map_err(|error| error.to_string())
    }

    pub(crate) async fn open_ai_database_catalog(
        &self,
        session_id: &str,
        native: Uuid,
        database: &str,
    ) -> Result<datastratum_mongodb::movement::Independent, String> {
        let connected = self
            .connection(session_id)
            .await
            .map_err(|error| error.message)?;
        let client = connected.client.lock().await;
        let current = client
            .as_ref()
            .filter(|client| client.identity() == native)
            .ok_or_else(|| stale().message)?;
        connected.ensure_open().map_err(|error| error.message)?;
        current
            .movement_verifier_for_database(database)
            .map_err(|error| error.to_string())
    }

    pub(crate) async fn lock_ai_catalog<'a>(
        &'a self,
        target: &WorkbenchTarget,
        native: Uuid,
    ) -> Result<impl Send + 'a + use<'a>, String> {
        let state = self.lock().await;
        let connected = match &*state {
            Status::Connected(current) if current.target == *target => current,
            _ => return Err(stale().message),
        };
        let client = connected.client.lock().await;
        if client
            .as_ref()
            .is_none_or(|client| client.identity() != native)
        {
            return Err(stale().message);
        }
        connected.ensure_open().map_err(|error| error.message)?;
        drop(client);
        Ok(state)
    }

    pub async fn connect_saved(
        &self,
        client: MongoConnection,
        owner: (Uuid, u32),
        fields: ProfileFields,
        profiles: Profiles,
    ) -> Result<WorkbenchContext, String> {
        let mut state = self.lock().await;
        if matches!(
            *state,
            Status::Connected(_) | Status::Closing { .. } | Status::ShutDown
        ) || (matches!(*state, Status::Pending) && self.launch.is_some())
        {
            let _ = client.close().await;
            return Err("Disconnect the active database session first.".into());
        }
        let environment = match fields.environment {
            ProfileEnvironment::Development => "Development",
            ProfileEnvironment::Staging => "Staging",
            ProfileEnvironment::Production => "Production",
        };
        let activity = match journal(profiles.directory()).await {
            Ok(activity) => activity,
            Err(fault) => {
                let _ = client.close().await;
                return Err(fault);
            }
        };
        if let Err(fault) = profiles.run(move |r| r.check_revision(owner)).await {
            let _ = client.close().await;
            return Err(fault);
        }
        let connected = Connected::new(
            client,
            activity,
            fields.name,
            environment.into(),
            Some((profiles, owner)),
        );
        self.recovery.lock().await.retire_earlier_revisions(owner);
        let context = WorkbenchContext::Connected {
            target: Box::new(connected.target.clone()),
        };
        *state = Status::Connected(Arc::new(connected));
        Ok(context)
    }

    pub async fn disconnect(&self, profile: Uuid, session: Uuid) -> Result<(), String> {
        let mut state = self.lock().await;
        let current = match &*state {
            Status::Connected(current)
            | Status::Closing {
                connection: current,
                ..
            } => current,
            _ => return Err("This session is no longer active.".into()),
        };
        if current.target.connection_id != profile.to_string()
            || current.target.session_id != session.to_string()
        {
            return Err("This session is no longer active.".into());
        }
        let current = current.clone();
        current.closed.store(true, Ordering::Release);
        if !matches!(*state, Status::Closing { .. }) {
            *state = Status::Closing {
                connection: current,
                profile_changed: false,
            };
        }
        Self::finish_close(&mut state).await
    }

    pub async fn selected_other(&self) {
        let mut state = self.lock().await;
        if !matches!(
            *state,
            Status::Connected(_) | Status::Closing { .. } | Status::ShutDown
        ) {
            *state = Status::Disconnected;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open(
        &self,
        session_id: &str,
        slot: MongoSlot,
        generation: u32,
        collection: Option<String>,
        filter: Option<MongoEqualityFilter>,
        limit: u16,
        query: Option<MongoGridQuery>,
        token: Option<&str>,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        // The window page this read belongs to, read before anything can wait.
        let page = self.page.load(Ordering::SeqCst);
        let connection = self.connection(session_id).await?;
        let mut request = Request::new(slot, collection, filter, limit)?;
        if query.is_some() && slot != MongoSlot::Collection {
            return Err(driver_error(DriverError::Sort));
        }
        request.query = query;
        // A collection read with a token can be cancelled and has no time limit. It is
        // registered before the slot lock, so a Cancel while it waits is not lost.
        let token = match token {
            Some(token) if slot == MongoSlot::Collection => {
                Some(Uuid::parse_str(token).map_err(|_| stale())?)
            }
            _ => None,
        };
        let registered = token
            .map(|token| Registered::new(&connection.running, token))
            .transpose()?;
        if let Some(registered) = &registered {
            registered.stop_if_replaced(&self.page, page);
        }
        let (comment, stop) = match (token, &registered) {
            (Some(token), Some(registered)) => (
                format!("datastratum:{token}"),
                Stop::Cancel(&registered.flag),
            ),
            _ => (String::new(), Stop::Bounded),
        };
        let outcome = match connection.lock_for_page_change(slot).await {
            Ok(_) if connection.closed.load(Ordering::Acquire) => Err(stale()),
            Ok(mut locked) => {
                locked
                    .begin(
                        &connection,
                        session_id,
                        generation,
                        request,
                        &comment,
                        stop,
                        page,
                    )
                    .await
            }
            Err(error) => Err(error),
        };
        drop(registered);
        self.validate(&connection).await?;
        outcome
    }

    pub(crate) async fn next(
        &self,
        session_id: &str,
        slot: MongoSlot,
        generation: u32,
        page_id: &str,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        let connection = self.connection(session_id).await?;
        let outcome = connection
            .lock_for_page_change(slot)
            .await?
            .next(&connection, session_id, generation, page_id)
            .await;
        self.validate(&connection).await?;
        outcome
    }

    pub(crate) async fn turn(
        &self,
        session_id: &str,
        generation: u32,
        page_id: &str,
        turn: MongoTurn,
        token: Option<&str>,
    ) -> Result<MongoDesktopPage, MongoDesktopError> {
        let page = self.page.load(Ordering::SeqCst);
        let connection = self.connection(session_id).await?;
        let token = token
            .map(|t| Uuid::parse_str(t).map_err(|_| stale()))
            .transpose()?
            .unwrap_or_else(Uuid::new_v4);
        let registered = Registered::new(&connection.running, token)?;
        registered.stop_if_replaced(&self.page, page);
        let cancelled = &registered.flag;
        let outcome = connection.lock_for_page_change(MongoSlot::Collection).await;
        let outcome = match outcome {
            Ok(_) if connection.closed.load(Ordering::Acquire) => Err(stale()),
            Ok(mut slot) => {
                slot.turn(
                    session_id,
                    generation,
                    page_id,
                    turn,
                    &format!("datastratum:{token}"),
                    cancelled,
                )
                .await
            }
            Err(error) => Err(error),
        };
        drop(registered);
        self.validate(&connection).await?;
        outcome
    }

    /// Stops the running collection read or count on the server.
    pub(crate) async fn cancel(
        &self,
        session_id: &str,
        token: &str,
    ) -> Result<(), MongoDesktopError> {
        let connection = self.connection(session_id).await?;
        let token = Uuid::parse_str(token).map_err(|_| stale())?;
        connection.stop_read(Some(token)).await
    }

    pub(crate) async fn close(
        &self,
        session_id: &str,
        slot: MongoSlot,
        generation: u32,
    ) -> Result<(), MongoDesktopError> {
        let connection = self.connection(session_id).await?;
        let mut slot = connection.lock_for_page_change(slot).await?;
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
        let inspection = MongoInspection {
            page_id: page_id.to_owned(),
            index,
            canonical_extended_json: document.canonical_extended_json.clone(),
            fields,
            field_count,
            field_offset,
        };
        drop(slot);
        self.validate(&connection).await?;
        Ok(inspection)
    }

    pub async fn confirms_rendered_object(&self, session_id: &str, collection: &str) -> bool {
        let Ok(connection) = self.connection(session_id).await else {
            return false;
        };
        for catalog in [&connection.discovery_catalog, &connection.catalog] {
            let slot = catalog.lock().await;
            if connection.ensure_open().is_err() {
                return false;
            }
            let page = slot.active.as_ref().and_then(|read| read.page.as_ref());
            if matches!(page.map(|p| &p.receipt.data), Some(MongoDesktopData::Catalog { collections, .. }) if collections.iter().any(|name| name == collection))
            {
                return true;
            }
        }
        false
    }

    /// Close the open connection for good. An error says what did not confirm it closed.
    pub async fn shutdown(&self) -> Result<(), String> {
        let mut state = self.lock().await;
        let current = match &*state {
            Status::Connected(current)
            | Status::Closing {
                connection: current,
                ..
            } => current.clone(),
            _ => {
                *state = Status::ShutDown;
                return Ok(());
            }
        };
        current.closed.store(true, Ordering::Release);
        // The connection stays held until its close has finished.
        let closed = current.close().await;
        *state = Status::ShutDown;
        closed
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn mongo_open(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    slot: MongoSlot,
    generation: u32,
    collection: Option<String>,
    filter: Option<MongoEqualityFilter>,
    limit: u16,
    query: Option<MongoGridQuery>,
    token: Option<String>,
) -> Result<MongoDesktopPage, MongoDesktopError> {
    browser
        .open(
            &session_id,
            slot,
            generation,
            collection,
            filter,
            limit,
            query,
            token.as_deref(),
        )
        .await
}

#[tauri::command]
pub async fn mongo_next(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    slot: MongoSlot,
    generation: u32,
    page_id: String,
) -> Result<MongoDesktopPage, MongoDesktopError> {
    browser.next(&session_id, slot, generation, &page_id).await
}

#[tauri::command]
pub async fn mongo_turn(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    generation: u32,
    page_id: String,
    turn: MongoTurn,
    token: Option<String>,
) -> Result<MongoDesktopPage, MongoDesktopError> {
    browser
        .turn(&session_id, generation, &page_id, turn, token.as_deref())
        .await
}

#[tauri::command]
pub async fn mongo_cancel(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    token: String,
) -> Result<(), MongoDesktopError> {
    browser.cancel(&session_id, &token).await
}

#[tauri::command]
pub async fn mongo_close(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    slot: MongoSlot,
    generation: u32,
) -> Result<(), MongoDesktopError> {
    browser.close(&session_id, slot, generation).await
}

#[tauri::command]
pub async fn mongo_inspect(
    browser: crate::workspaces::Scoped<MongoBrowser>,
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

#[cfg(test)]
mod reads_tests {
    use super::{EARLY_CANCELS, Reads, Registered};
    use std::sync::atomic::Ordering;
    use uuid::Uuid;

    #[test]
    fn every_overlapping_read_stays_reachable() {
        let mut reads = Reads::default();
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let a = reads.register(first);
        let b = reads.register(second);
        // The second registration does not hide the first: Cancel reaches it alone.
        assert_eq!(reads.stop(Some(first)), vec![first]);
        assert!(a.load(Ordering::Acquire) && !b.load(Ordering::Acquire));
        // Each read removes only its own entry.
        reads.finish(first, &a);
        assert!(!reads.holds(first) && reads.holds(second));
        let c = reads.register(first);
        assert!(
            !c.load(Ordering::Acquire),
            "a finished read leaves no cancel behind"
        );
        // Close stops every registered read.
        let mut all = reads.stop(None);
        all.sort();
        let mut expected = vec![first, second];
        expected.sort();
        assert_eq!(all, expected);
        assert!(b.load(Ordering::Acquire) && c.load(Ordering::Acquire));
        assert!(reads.early.is_empty());
    }

    #[test]
    fn a_cancel_before_the_read_registers_is_kept_and_bounded() {
        let mut reads = Reads::default();
        let early = Uuid::new_v4();
        assert!(reads.stop(Some(early)).is_empty());
        assert!(reads.register(early).load(Ordering::Acquire));
        assert!(reads.early.is_empty(), "the read claimed its cancel");
        let late = Uuid::new_v4();
        assert!(!reads.register(late).load(Ordering::Acquire));

        let tokens: Vec<Uuid> = (0..=EARLY_CANCELS).map(|_| Uuid::new_v4()).collect();
        for token in &tokens {
            reads.stop(Some(*token));
        }
        assert_eq!(reads.early.len(), EARLY_CANCELS);
        assert!(!reads.register(tokens[0]).load(Ordering::Acquire));
        assert!(
            reads
                .register(tokens[EARLY_CANCELS])
                .load(Ordering::Acquire)
        );
    }

    #[test]
    fn a_read_that_panics_leaves_no_registration() {
        let reads = std::sync::Mutex::new(Reads::default());
        let token = Uuid::new_v4();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _registered = Registered::new(&reads, token).unwrap();
            assert!(reads.lock().unwrap().holds(token));
            panic!("the read failed");
        }));
        assert!(panicked.is_err());
        assert!(!reads.lock().unwrap().holds(token));
    }
}
