//! Bounded native reads on an already authorized MongoDB database.

pub mod aggregation;
pub mod diagram;
mod discovery;
mod document;
pub mod edit;
mod filter;
pub mod grid;
pub mod inspector;
pub mod keyset;
pub mod movement;
mod pages;
#[cfg(test)]
mod tests;
pub mod validator;

pub use discovery::{CatalogAuthority, catalog_authority, catalog_databases, discover_databases};

use datastratum_core::{
    Document, MongoCollectionPage, MongoDocumentPage, MongoEqualityFilter, MongoGridQuery,
    MongoPageEnd,
};
use mongodb::{
    Cursor, Database,
    bson::{Document as BsonDocument, RawDocument, RawDocumentBuf, doc},
    error::ErrorKind,
    options::Collation,
};
use pages::{Pages, Record};
use std::{error::Error as StdError, future::Future, time::Duration};

const BATCH: u32 = 16;
const SERVER_TIME: Duration = Duration::from_secs(8);
const READ_TIME: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("The MongoDB page size must be between 1 and 100.")]
    PageLimit,
    #[error("Choose a literal top-level MongoDB group field of 1 to 255 UTF-8 bytes.")]
    GroupField,
    #[error("This MongoDB aggregation has already run.")]
    AggregateUsed,
    #[error("The MongoDB collection name is invalid.")]
    CollectionName,
    #[error("The collection is unavailable for this database and role.")]
    Unavailable,
    #[error(
        "Table Data opens MongoDB collections only. This name is a view or a time series collection, which need not keep _id unique, so its pages could skip documents."
    )]
    NotCollection,
    #[error(
        "The MongoDB equality filter requires one literal field and a supported canonical Extended JSON scalar."
    )]
    Filter,
    #[error("Choose a literal top-level BSON field that supports native sorting.")]
    Sort,
    #[error("This grid change requires bounded canonical BSON values and a complete document.")]
    GridChange,
    #[error("Enter a JSON Schema validator up to 16 KiB with unique field names.")]
    Validator,
    #[error(
        "This field requires an existing top-level BSON Int64 and an immutable ObjectId document identifier."
    )]
    EditUnavailable,
    #[error("A writable MongoDB primary is unavailable for the verification read.")]
    PrimaryUnavailable,
    #[error("MongoDB rejected the read (code {0}).")]
    Server(i32),
    #[error("MongoDB authentication failed.")]
    Authentication,
    #[error("The MongoDB read exceeded its time limit.")]
    TimedOut,
    #[error("The MongoDB cursor was interrupted. Open the collection or catalog again.")]
    Interrupted,
    #[error("No document with that _id matches the current filter.")]
    KeyNotFound,
    #[error(
        "Some documents hold an array in this sort field. MongoDB sorts an array by one of its elements, so Table Data cannot page by this field in that order. Sort by _id or by another field."
    )]
    SortArray,
    #[error("The MongoDB read was cancelled.")]
    Cancelled,
    #[error("MongoDB returned an invalid collection or document response.")]
    InvalidResponse,
    #[error("The native MongoDB read failed.")]
    Read,
    #[error("The MongoDB document or collection metadata exceeds the data movement limit.")]
    MovementLimit,
    #[error("The document cannot be transferred without changing its original BSON bytes.")]
    MovementDocument,
    #[error("Appending to a capped destination could evict existing MongoDB records.")]
    MovementCapped,
}

impl Error {
    /// Whether this error is how a read stops after a cancel: refused before it reached
    /// the server, or interrupted there by `killOp`.
    pub fn cancelled(&self) -> bool {
        matches!(self, Self::Cancelled | Self::Server(11601 | 237))
    }
}

impl From<mongodb::error::Error> for Error {
    fn from(error: mongodb::error::Error) -> Self {
        let mut source = Some(&error);
        let mut fallback = Self::Read;
        while let Some(error) = source {
            if let ErrorKind::Command(command) = error.kind.as_ref() {
                return Self::Server(command.code);
            }
            if let Some(response) = error.server_response() {
                if let Ok(code) = response.get_i32("code") {
                    return Self::Server(code);
                }
                if let Ok(code) = response.get_i64("code")
                    && let Ok(code) = i32::try_from(code)
                {
                    return Self::Server(code);
                }
            }
            if matches!(error.kind.as_ref(), ErrorKind::Authentication { .. }) {
                fallback = Self::Authentication;
            }
            // The driver wraps a SCRAM command reply in a boxed native error.
            // Preserve its numeric code without reading the diagnostic text.
            source = error.source().and_then(|cause| {
                cause.downcast_ref::<mongodb::error::Error>().or_else(|| {
                    cause
                        .downcast_ref::<Box<mongodb::error::Error>>()
                        .map(Box::as_ref)
                })
            });
        }
        fallback
    }
}

async fn bounded<T>(read: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(READ_TIME, read)
        .await
        .map_err(|_| Error::TimedOut)?
}

pub(crate) fn valid_collection(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && !name.contains('\0')
}

async fn catalog(db: &Database, name: Option<&str>) -> Result<Cursor<RawDocumentBuf>, Error> {
    let mut filter = doc! { "type": "collection" };
    if let Some(name) = name {
        filter.insert("name", name);
    }
    // list_collection_names collects the entire catalog. The name-only
    // command cursor also works for roles with grants on individual collections.
    let command = doc! {
        "listCollections": 1, "nameOnly": true, "authorizedCollections": true,
        "filter": filter, "cursor": { "batchSize": BATCH as i32 },
        "maxTimeMS": SERVER_TIME.as_millis() as i64,
    };
    Ok(db
        .run_cursor_command(command)
        .batch_size(BATCH)
        .await?
        .with_type())
}

fn collection_name(raw: &RawDocument) -> Result<&str, Error> {
    let name = raw.get_str("name").map_err(|_| Error::InvalidResponse)?;
    if raw.get_str("type") != Ok("collection") || !valid_collection(name) {
        return Err(Error::InvalidResponse);
    }
    Ok(name)
}

pub struct CollectionCursor(Pages<String>);

impl CollectionCursor {
    pub async fn open(database: &Database) -> Result<Self, Error> {
        Ok(Self(Pages::new(bounded(catalog(database, None)).await?)))
    }

    /// MongoDB's native catalog order. The retained cursor owns continuation.
    pub async fn page(&mut self, limit: u16) -> Result<MongoCollectionPage, Error> {
        let (collections, end) = self
            .0
            .read(limit, |raw| {
                let name = collection_name(raw)?;
                let bytes = serde_json::to_string(name)
                    .map_err(|_| Error::InvalidResponse)?
                    .len();
                Ok(Record::Value(name.to_owned(), bytes))
            })
            .await?;
        Ok(MongoCollectionPage {
            collections,
            has_more: end == MongoPageEnd::More,
        })
    }
}

pub struct DocumentCursor(Pages<Document>);

impl DocumentCursor {
    pub async fn open(
        database: &Database,
        collection: &str,
        equality: Option<&MongoEqualityFilter>,
    ) -> Result<Self, Error> {
        Self::open_grid(database, collection, equality, None).await
    }

    pub async fn open_grid(
        database: &Database,
        collection: &str,
        equality: Option<&MongoEqualityFilter>,
        query: Option<&MongoGridQuery>,
    ) -> Result<Self, Error> {
        if !valid_collection(collection) {
            return Err(Error::CollectionName);
        }
        let predicate: BsonDocument =
            match (equality, query.and_then(|query| query.comparison.as_ref())) {
                (Some(filter), Some(comparison)) => filter::grid_predicate(filter, comparison)?,
                (Some(filter), None) => filter::predicate(filter)?,
                (None, None) => BsonDocument::new(),
                (None, Some(_)) => return Err(Error::Filter),
            };
        let mut ordering = BsonDocument::new();
        if let Some(sort) = query.and_then(|query| query.sort.as_ref()) {
            if sort.field != "_id" && !grid::editable_field(&sort.field) {
                return Err(Error::Sort);
            }
            ordering.insert(&sort.field, if sort.descending { -1 } else { 1 });
        }
        if !ordering.contains_key("_id") {
            ordering.insert("_id", 1);
        }
        bounded(async {
            let mut names = catalog(database, Some(collection)).await?;
            if !names.advance().await? || collection_name(names.current())? != collection {
                return Err(Error::Unavailable);
            }
            drop(names);
            let cursor = database
                .collection::<RawDocumentBuf>(collection)
                .find(predicate)
                .sort(ordering)
                .collation(Collation::builder().locale("simple").build())
                .batch_size(BATCH)
                .allow_disk_use(false)
                .max_time(SERVER_TIME)
                .await?;
            Ok(Self(Pages::new(cursor)))
        })
        .await
    }

    pub async fn page(&mut self, limit: u16) -> Result<MongoDocumentPage, Error> {
        let (documents, end) = self.0.read(limit, document::project).await?;
        Ok(MongoDocumentPage { documents, end })
    }
}
