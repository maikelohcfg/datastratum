//! Table Data pages read by key in both directions. Every page is one bounded `find`
//! ordered by the chosen field and then `_id`. A page boundary is the order values of
//! its first or last document; the server compares them in BSON order with `$expr`,
//! which uses the `_id` index for the default order.
use crate::{Error, document, filter, grid, pages::Pages};
use datastratum_core::{
    Document, MONGO_MAX_PAGE_ROWS, MongoEqualityFilter, MongoGridQuery, MongoPageEnd,
};
use mongodb::{
    Database,
    bson::{Bson, Document as BsonDocument, RawDocument, doc, oid::ObjectId},
    options::Collation,
};

/// The order values of one document: the sort field (missing as null) and `_id`.
#[derive(Clone, Debug, PartialEq)]
pub struct Bound {
    sort: Option<Bson>,
    id: Bson,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Window {
    First,
    /// Documents strictly after the boundary.
    After(Bound),
    /// The same page again: documents at or after the boundary.
    From(Bound),
    /// Documents strictly before the boundary, read backwards from it.
    Before(Bound),
    /// The final documents, read backwards from the end without a count.
    Last,
    /// The document with this `_id` and the ones after it.
    Key(Bson),
}

pub struct Page {
    pub documents: Vec<Document>,
    /// Why the page ended, in reading order: `More` means documents follow it.
    pub end: MongoPageEnd,
    pub has_next: bool,
    pub has_previous: bool,
    pub first: Option<Bound>,
    pub last: Option<Bound>,
}

/// The collection, filter and order one Table Data tab reads.
pub struct Grid {
    collection: String,
    predicate: BsonDocument,
    sort: Option<(String, bool)>,
    id_descending: bool,
}

fn field(name: &str) -> Bson {
    Bson::Document(doc! { "$ifNull": [
        { "$getField": { "field": { "$literal": name }, "input": "$$ROOT" } },
        Bson::Null
    ] })
}

impl Grid {
    pub fn new(
        collection: &str,
        equality: Option<&MongoEqualityFilter>,
        query: Option<&MongoGridQuery>,
    ) -> Result<Self, Error> {
        if !crate::valid_collection(collection) {
            return Err(Error::CollectionName);
        }
        let predicate = match (equality, query.and_then(|query| query.comparison.as_ref())) {
            (Some(filter), Some(comparison)) => filter::grid_predicate(filter, comparison)?,
            (Some(filter), None) => filter::predicate(filter)?,
            (None, None) => BsonDocument::new(),
            (None, Some(_)) => return Err(Error::Filter),
        };
        let (sort, id_descending) = match query.and_then(|query| query.sort.as_ref()) {
            Some(sort) if sort.field == "_id" => (None, sort.descending),
            Some(sort) if grid::editable_field(&sort.field) => {
                (Some((sort.field.clone(), sort.descending)), false)
            }
            Some(_) => return Err(Error::Sort),
            None => (None, false),
        };
        Ok(Self {
            collection: collection.to_owned(),
            predicate,
            sort,
            id_descending,
        })
    }

    pub fn filtered(&self) -> bool {
        !self.predicate.is_empty()
    }

    /// Each order part: its value expression, its direction (true is descending).
    fn parts(&self) -> Vec<(Bson, bool)> {
        let mut parts = Vec::new();
        if let Some((name, descending)) = &self.sort {
            parts.push((field(name), *descending));
        }
        parts.push((Bson::String("$_id".into()), self.id_descending));
        parts
    }

    fn ordering(&self, reverse: bool) -> BsonDocument {
        let mut order = BsonDocument::new();
        let direction = |descending: bool| if descending != reverse { -1 } else { 1 };
        if let Some((name, descending)) = &self.sort {
            order.insert(name.clone(), direction(*descending));
        }
        order.insert("_id", direction(self.id_descending));
        order
    }

    fn values(&self, bound: &Bound) -> Vec<Bson> {
        let mut values = Vec::new();
        if self.sort.is_some() {
            values.push(bound.sort.clone().unwrap_or(Bson::Null));
        }
        values.push(bound.id.clone());
        values
    }

    /// Documents after (or with `inclusive`, at or after) the boundary in reading order.
    fn keyset(&self, bound: &Bound, reverse: bool, inclusive: bool) -> BsonDocument {
        let values = self.values(bound);
        let mut terms = Vec::new();
        let mut prefix: Vec<Bson> = Vec::new();
        for ((expr, descending), value) in self.parts().into_iter().zip(values) {
            let value = Bson::Document(doc! { "$literal": value });
            let op = if descending != reverse { "$lt" } else { "$gt" };
            let mut term = prefix.clone();
            term.push(Bson::Document(doc! { op: [expr.clone(), value.clone()] }));
            terms.push(Bson::Document(doc! { "$and": term }));
            prefix.push(Bson::Document(doc! { "$eq": [expr, value] }));
        }
        if inclusive {
            terms.push(Bson::Document(doc! { "$and": prefix }));
        }
        doc! { "$expr": { "$or": terms } }
    }

    fn bound(&self, raw: &RawDocument) -> Result<Bound, Error> {
        let id = raw
            .get("_id")
            .ok()
            .flatten()
            .and_then(|v| Bson::try_from(v).ok())
            .ok_or(Error::InvalidResponse)?;
        let sort = match &self.sort {
            Some((name, _)) => raw
                .get(name)
                .ok()
                .flatten()
                .map(|v| Bson::try_from(v).map_err(|_| Error::InvalidResponse))
                .transpose()?,
            None => None,
        };
        Ok(Bound { sort, id })
    }

    fn filter(&self, extra: Option<BsonDocument>) -> BsonDocument {
        match (self.predicate.is_empty(), extra) {
            (_, None) => self.predicate.clone(),
            (true, Some(extra)) => extra,
            (false, Some(extra)) => doc! { "$and": [self.predicate.clone(), extra] },
        }
    }

    /// Reads one page. No time limit applies; `comment` tags the server operation so
    /// `cancel` can stop it.
    pub async fn read(
        &self,
        database: &Database,
        window: &Window,
        limit: u16,
        comment: &str,
    ) -> Result<Page, Error> {
        if !(1..=MONGO_MAX_PAGE_ROWS).contains(&limit) {
            return Err(Error::PageLimit);
        }
        let reverse = matches!(window, Window::Before(_) | Window::Last);
        let extra = match window {
            Window::First | Window::Last => None,
            Window::After(bound) | Window::Before(bound) => {
                Some(self.keyset(bound, reverse, false))
            }
            Window::From(bound) => Some(self.keyset(bound, false, true)),
            Window::Key(id) => {
                let found = self
                    .find_one(database, doc! { "_id": id.clone() }, comment)
                    .await?;
                Some(self.keyset(&found.ok_or(Error::KeyNotFound)?, false, true))
            }
        };
        let cursor = database
            .collection::<mongodb::bson::RawDocumentBuf>(&self.collection)
            .find(self.filter(extra))
            .sort(self.ordering(reverse))
            .collation(Collation::builder().locale("simple").build())
            .limit(i64::from(limit) + 1)
            .batch_size(u32::from(limit) + 1)
            .allow_disk_use(false)
            .comment(Bson::String(comment.to_owned()))
            .await?;
        let (mut documents, end) = Pages::new(cursor)
            .read_unbounded(limit, document::project)
            .await?;
        let more = end == MongoPageEnd::More;
        let edge = |doc: Option<&Document>| {
            doc.map(|d| {
                RawDocument::from_bytes(&d.bson)
                    .map_err(|_| Error::InvalidResponse)
                    .and_then(|raw| self.bound(raw))
            })
            .transpose()
        };
        if reverse {
            documents.reverse();
        }
        let first = edge(documents.first())?;
        let last = edge(documents.last())?;
        let (has_next, has_previous) = match window {
            Window::First => (more, false),
            Window::After(_) | Window::From(_) | Window::Key(_) => (more, true),
            Window::Before(_) => (true, more),
            Window::Last => (false, more),
        };
        // A stop before an oversized or unrepresentable document ends the read in its direction.
        let end = if reverse {
            if has_next {
                MongoPageEnd::More
            } else {
                MongoPageEnd::Exhausted
            }
        } else {
            end
        };
        Ok(Page {
            documents,
            end,
            has_next,
            has_previous,
            first,
            last,
        })
    }

    async fn find_one(
        &self,
        database: &Database,
        key: BsonDocument,
        comment: &str,
    ) -> Result<Option<Bound>, Error> {
        let mut cursor = database
            .collection::<mongodb::bson::RawDocumentBuf>(&self.collection)
            .find(self.filter(Some(key)))
            .collation(Collation::builder().locale("simple").build())
            .limit(1)
            .comment(Bson::String(comment.to_owned()))
            .await?;
        if !cursor.advance().await? {
            return Ok(None);
        }
        self.bound(cursor.current()).map(Some)
    }

    /// The exact number of matching documents. No time limit; cancel through `comment`.
    pub async fn count(&self, database: &Database, comment: &str) -> Result<u64, Error> {
        Ok(database
            .collection::<BsonDocument>(&self.collection)
            .count_documents(self.predicate.clone())
            .collation(Collation::builder().locale("simple").build())
            .comment(Bson::String(comment.to_owned()))
            .await?)
    }

    /// The collection's document count from its metadata, without a filter.
    pub async fn estimate(&self, database: &Database) -> Result<u64, Error> {
        Ok(database
            .collection::<BsonDocument>(&self.collection)
            .estimated_document_count()
            .max_time(crate::SERVER_TIME)
            .await?)
    }
}

/// Stops this user's server operations tagged with `comment`. Users may always list and
/// stop their own operations.
pub async fn cancel(database: &Database, comment: &str) -> Result<usize, Error> {
    let admin = database.client().database("admin");
    let reply = admin
        .run_command(doc! { "currentOp": true, "$ownOps": true, "command.comment": comment })
        .await?;
    let operations = reply
        .get_array("inprog")
        .map_err(|_| Error::InvalidResponse)?;
    let mut stopped = 0;
    for operation in operations {
        let Some(id) = operation.as_document().and_then(|op| op.get("opid")) else {
            continue;
        };
        admin
            .run_command(doc! { "killOp": 1, "op": id.clone() })
            .await?;
        stopped += 1;
    }
    Ok(stopped)
}

/// A typed `_id` from the pager. Extended JSON is read as written; a bare 24-digit
/// hexadecimal value is an ObjectId, a bare integer an Int64 (MongoDB matches numbers
/// across numeric types), and anything else a string.
pub fn key_value(text: &str) -> Result<Bson, Error> {
    let text = text.trim();
    if text.is_empty() || text.len() > datastratum_core::MONGO_MAX_FILTER_BYTES {
        return Err(Error::Filter);
    }
    if let Ok(number) = text.parse::<i64>() {
        return Ok(Bson::Int64(number));
    }
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(text) {
        return Bson::try_from(json).map_err(|_| Error::Filter);
    }
    if text.len() == 24 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return ObjectId::parse_str(text)
            .map(Bson::ObjectId)
            .map_err(|_| Error::Filter);
    }
    Ok(Bson::String(text.to_owned()))
}
