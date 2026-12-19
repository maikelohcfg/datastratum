//! Table Data pages read by key in both directions. Every page is one bounded `find`
//! ordered by the chosen field and then `_id`. A page boundary is the order values of
//! its first or last document; the server compares them in BSON order with `$expr`,
//! which uses the `_id` index for the default order.
//!
//! A sort field that holds an array is refused: find sorts an array by its smallest or
//! largest element, while `$expr` compares the whole array, so the two orders disagree.
use crate::{Error, SERVER_TIME, document, filter, grid, pages::Pages};
use datastratum_core::{
    Document, MONGO_MAX_PAGE_ROWS, MongoEqualityFilter, MongoGridQuery, MongoPageEnd,
};
use mongodb::{
    Database,
    bson::{Bson, Document as BsonDocument, RawDocument, doc, oid::ObjectId},
    options::Collation,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How a read ends if it runs long.
#[derive(Clone, Copy, Debug)]
pub enum Stop<'a> {
    /// No time limit. `cancel` stops the server operations tagged with the read's
    /// comment, and no server call starts once the flag is set.
    Cancel(&'a AtomicBool),
    /// A read nobody can cancel. Each server call has the 8 s server time limit and the
    /// whole read the 10 s client limit that browsing had before reads could be cancelled.
    Bounded,
}

/// The flag of a bounded read, which nothing sets.
static NEVER: AtomicBool = AtomicBool::new(false);

impl<'a> Stop<'a> {
    pub fn flag(&self) -> &'a AtomicBool {
        match self {
            Stop::Cancel(flag) => flag,
            Stop::Bounded => &NEVER,
        }
    }
    fn max_time(&self) -> Option<Duration> {
        matches!(self, Stop::Bounded).then_some(SERVER_TIME)
    }
}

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
    /// The direction of `_id`, which breaks ties: the sort field's direction, so one
    /// index on the field and `_id` serves the order both ways.
    id_descending: bool,
    /// The sort field was found to hold no array in the matching documents.
    no_arrays: AtomicBool,
}

/// A top-level field as an aggregation value, missing read as null. A sort field never
/// contains a period or starts with `$`, so a plain field path reads it on any server
/// version; a name with `$` elsewhere is read with `$getField` (MongoDB 5.0 or later).
fn field(name: &str) -> Bson {
    let value = if name.contains('$') {
        Bson::Document(doc! { "$getField": { "field": { "$literal": name }, "input": "$$ROOT" } })
    } else {
        Bson::String(format!("${name}"))
    };
    Bson::Document(doc! { "$ifNull": [value, Bson::Null] })
}

/// Test builds only: decides, from the collection's name, which page reads also wait a
/// second per document on the server, so a test can hold a read past its bound and stop
/// it through the real cancel and time limits. Nothing is slowed until a test installs it.
#[cfg(feature = "test-hooks")]
static SLOW_READ: std::sync::OnceLock<fn(&str) -> bool> = std::sync::OnceLock::new();

/// Test builds only: installs the slow-read hook for this process. Only the first
/// installation counts.
#[cfg(feature = "test-hooks")]
pub fn install_slow_read(slow: fn(&str) -> bool) {
    let _ = SLOW_READ.set(slow);
}

/// Refuses a name that is a view or a time series collection. The grid pages by `_id`,
/// which only a plain collection keeps unique: a view can repeat it (`$unwind`), and
/// pages would then skip the documents that tie at a page edge. A name the role cannot
/// list, or that does not exist, is left to the read itself.
pub async fn refuse_views(database: &Database, collection: &str) -> Result<(), Error> {
    crate::bounded(async {
        let command = doc! {
            "listCollections": 1, "nameOnly": true, "authorizedCollections": true,
            "filter": { "name": collection }, "cursor": { "batchSize": 1 },
            "maxTimeMS": crate::SERVER_TIME.as_millis() as i64,
        };
        let mut cursor = database
            .run_cursor_command(command)
            .await?
            .with_type::<mongodb::bson::RawDocumentBuf>();
        if cursor.advance().await?
            && cursor
                .current()
                .get_str("type")
                .is_ok_and(|kind| kind != "collection")
        {
            return Err(Error::NotCollection);
        }
        Ok(())
    })
    .await
}

/// Refuses a server call once the read has been cancelled.
fn running(cancelled: &AtomicBool) -> Result<(), Error> {
    if cancelled.load(Ordering::Acquire) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

/// Whether `index` is a plain ascending or descending index whose first key is `field`
/// and that holds an entry for every document.
fn covers_all(index: &BsonDocument, field: &str) -> bool {
    let first = index
        .get_document("key")
        .ok()
        .and_then(|key| key.iter().next());
    let ordered = first.is_some_and(|(key, direction)| {
        key == field
            && match direction {
                Bson::Int32(n) => *n != 0,
                Bson::Int64(n) => *n != 0,
                Bson::Double(n) => *n != 0.0,
                _ => false,
            }
    });
    let set = |option: &str| index.get_bool(option).unwrap_or(false);
    ordered && !index.contains_key("partialFilterExpression") && !set("sparse") && !set("hidden")
}

/// Collects the multikey answer of every scan of `index` in an explained plan: one per
/// shard on a sharded collection, where each shard keeps its own multikey marks. An answer
/// is None when the scan reports neither `multiKeyPaths` for `field` nor `isMultiKey`.
/// The scan may sit at any depth, as the plan's shape differs between the classic and the
/// slot-based engine.
fn multikey_scans(plan: &Bson, index: &str, field: &str, found: &mut Vec<Option<bool>>) {
    match plan {
        Bson::Document(stage) => {
            if stage.get_str("stage") == Ok("IXSCAN") && stage.get_str("indexName") == Ok(index) {
                found.push(match stage.get_document("multiKeyPaths") {
                    Ok(paths) => paths.get_array(field).ok().map(|path| !path.is_empty()),
                    Err(_) => stage.get_bool("isMultiKey").ok(),
                });
                return;
            }
            for value in stage.values() {
                multikey_scans(value, index, field, found);
            }
        }
        Bson::Array(values) => {
            for value in values {
                multikey_scans(value, index, field, found);
            }
        }
        _ => {}
    }
}

/// Whether any stage of an explained plan lists `shards`, as a plan through `mongos` does.
fn sharded(plan: &Bson) -> bool {
    match plan {
        Bson::Document(stage) => stage.contains_key("shards") || stage.values().any(sharded),
        Bson::Array(values) => values.iter().any(sharded),
        _ => false,
    }
}

/// Whether an explain of a query hinted to `index` proves that no document holds an array
/// at `field`: it is not a sharded plan, it has at least one scan of the index, and every
/// such scan reports the field as not multikey. Anything else keeps the probe.
/// Explains, one by one, the listed indexes that cover every document with `field` as
/// their first key, until one rules out arrays. An explain that fails or times out ends
/// the check: a server that is stuck or refusing then costs one wait before the probe,
/// not one per index.
async fn indexes_rule_out_arrays<F, Explained>(
    indexes: &[Bson],
    field: &str,
    mut explain: F,
) -> bool
where
    F: FnMut(&str) -> Explained,
    Explained: std::future::Future<Output = Option<BsonDocument>>,
{
    for index in indexes.iter().filter_map(Bson::as_document) {
        let Some(index_name) = index
            .get_str("name")
            .ok()
            .filter(|_| covers_all(index, field))
        else {
            continue;
        };
        let Some(explained) = explain(index_name).await else {
            return false;
        };
        if explain_rules_out_arrays(&explained, index_name, field) {
            return true;
        }
    }
    false
}

fn explain_rules_out_arrays(explained: &BsonDocument, index: &str, field: &str) -> bool {
    let plan = Bson::Document(explained.clone());
    if sharded(&plan) {
        return false;
    }
    let mut found = Vec::new();
    multikey_scans(&plan, index, field, &mut found);
    !found.is_empty() && found.iter().all(|answer| *answer == Some(false))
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
                (Some((sort.field.clone(), sort.descending)), sort.descending)
            }
            Some(_) => return Err(Error::Sort),
            None => (None, false),
        };
        Ok(Self {
            collection: collection.to_owned(),
            predicate,
            sort,
            id_descending,
            no_arrays: AtomicBool::new(false),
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
        if matches!(sort, Some(Bson::Array(_))) {
            return Err(Error::SortArray);
        }
        Ok(Bound { sort, id })
    }

    fn filter(&self, extra: Option<BsonDocument>) -> BsonDocument {
        match (self.predicate.is_empty(), extra) {
            (_, None) => self.predicate.clone(),
            (true, Some(extra)) => extra,
            (false, Some(extra)) => doc! { "$and": [self.predicate.clone(), extra] },
        }
    }

    /// Refuses a sort field that holds an array in any matching document. The check runs
    /// before the first page of this order, under the same `comment` so Cancel stops it;
    /// later pages refuse a boundary that is an array.
    async fn refuse_arrays(
        &self,
        database: &Database,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<(), Error> {
        let cancelled = stop.flag();
        let Some((name, _)) = &self.sort else {
            return Ok(());
        };
        if self.no_arrays.load(Ordering::Acquire) {
            return Ok(());
        }
        running(cancelled)?;
        if self
            .index_rules_out_arrays(database, name, comment, stop)
            .await
        {
            self.no_arrays.store(true, Ordering::Release);
            return Ok(());
        }
        running(cancelled)?;
        let mut probe = BsonDocument::new();
        probe.insert(name.clone(), doc! { "$type": "array" });
        let collection = database.collection::<mongodb::bson::RawDocumentBuf>(&self.collection);
        let mut find = collection
            .find(self.filter(Some(probe)))
            .projection(doc! { "_id": 1 })
            .limit(1)
            .comment(Bson::String(comment.to_owned()));
        if let Some(time) = stop.max_time() {
            find = find.max_time(time);
        }
        let mut cursor = find.await?;
        if cursor.advance().await? {
            return Err(Error::SortArray);
        }
        self.no_arrays.store(true, Ordering::Release);
        Ok(())
    }

    /// Whether an index shows that no document holds an array at the sort field, so the
    /// probe, which examines every matching document when none has one, can be skipped.
    /// The server marks an index multikey, for each indexed path, before it stores the
    /// first document with an array there, and does not clear the mark when the array
    /// goes. An ascending or descending index whose first key is the field and that holds
    /// every document (not partial, not sparse, not hidden) qualifies when the explain of
    /// a query hinted to it reports no multikey path for the field. Anything else, an
    /// error included, leaves the decision to the probe.
    async fn index_rules_out_arrays(
        &self,
        database: &Database,
        name: &str,
        comment: &str,
        stop: Stop<'_>,
    ) -> bool {
        // Each command has the server time limit and waits no longer than it here, goes
        // where the page read goes (the database's read preference), and does not start
        // once the read is cancelled; Cancel stops a running one by `comment`. Any
        // failure, a timeout included, only means the probe runs.
        let run = |mut command: BsonDocument| {
            command.insert("comment", comment);
            command.insert("maxTimeMS", SERVER_TIME.as_millis() as i64);
            let mut run = database.run_command(command);
            if let Some(criteria) = database.selection_criteria() {
                run = run.selection_criteria(criteria.clone());
            }
            let cancelled = stop.flag().load(Ordering::Acquire);
            async move {
                if cancelled {
                    return None;
                }
                tokio::time::timeout(SERVER_TIME, run).await.ok()?.ok()
            }
        };
        let Some(listed) = run(doc! { "listIndexes": &self.collection }).await else {
            return false;
        };
        let Ok(indexes) = listed
            .get_document("cursor")
            .and_then(|cursor| cursor.get_array("firstBatch"))
        else {
            return false;
        };
        indexes_rule_out_arrays(indexes, name, |index_name| {
            run(doc! {
                "explain": {
                    "find": &self.collection,
                    "filter": {},
                    "hint": index_name,
                    "limit": 1,
                },
                "verbosity": "queryPlanner",
            })
        })
        .await
    }

    /// Reads one page. No time limit applies; `comment` tags the server operation so
    /// `cancel` can stop it, and no server call starts once `cancelled` is set.
    pub async fn read(
        &self,
        database: &Database,
        window: &Window,
        limit: u16,
        comment: &str,
        cancelled: &AtomicBool,
    ) -> Result<Page, Error> {
        self.read_until(database, window, limit, comment, Stop::Cancel(cancelled))
            .await
    }

    /// Reads one page until `stop` ends it.
    pub async fn read_until(
        &self,
        database: &Database,
        window: &Window,
        limit: u16,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<Page, Error> {
        match stop {
            Stop::Bounded => {
                crate::bounded(self.read_page(database, window, limit, comment, stop)).await
            }
            Stop::Cancel(_) => self.read_page(database, window, limit, comment, stop).await,
        }
    }

    async fn read_page(
        &self,
        database: &Database,
        window: &Window,
        limit: u16,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<Page, Error> {
        let cancelled = stop.flag();
        if !(1..=MONGO_MAX_PAGE_ROWS).contains(&limit) {
            return Err(Error::PageLimit);
        }
        self.refuse_arrays(database, comment, stop).await?;
        let reverse = matches!(window, Window::Before(_) | Window::Last);
        let extra = match window {
            Window::First | Window::Last => None,
            Window::After(bound) | Window::Before(bound) => {
                Some(self.keyset(bound, reverse, false))
            }
            Window::From(bound) => Some(self.keyset(bound, false, true)),
            Window::Key(id) => {
                running(cancelled)?;
                let found = self
                    .find_one(database, doc! { "_id": id.clone() }, comment, stop)
                    .await?;
                Some(self.keyset(&found.ok_or(Error::KeyNotFound)?, false, true))
            }
        };
        running(cancelled)?;
        #[allow(unused_mut)]
        let mut filter = self.filter(extra);
        #[cfg(feature = "test-hooks")]
        if SLOW_READ.get().is_some_and(|slow| slow(&self.collection)) {
            filter = doc! { "$and": [filter, {
                "$where": "function() { sleep(1000); return false; }"
            }] };
        }
        let collection = database.collection::<mongodb::bson::RawDocumentBuf>(&self.collection);
        let mut find = collection
            .find(filter)
            .sort(self.ordering(reverse))
            .collation(Collation::builder().locale("simple").build())
            .limit(i64::from(limit) + 1)
            .batch_size(u32::from(limit) + 1)
            .allow_disk_use(false)
            .comment(Bson::String(comment.to_owned()));
        if let Some(time) = stop.max_time() {
            find = find.max_time(time);
        }
        let cursor = find.await?;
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
        stop: Stop<'_>,
    ) -> Result<Option<Bound>, Error> {
        let collection = database.collection::<mongodb::bson::RawDocumentBuf>(&self.collection);
        let mut find = collection
            .find(self.filter(Some(key)))
            .collation(Collation::builder().locale("simple").build())
            .limit(1)
            .comment(Bson::String(comment.to_owned()));
        if let Some(time) = stop.max_time() {
            find = find.max_time(time);
        }
        let mut cursor = find.await?;
        if !cursor.advance().await? {
            return Ok(None);
        }
        self.bound(cursor.current()).map(Some)
    }

    /// The exact number of matching documents. No time limit; cancel through `comment`.
    pub async fn count(
        &self,
        database: &Database,
        comment: &str,
        cancelled: &AtomicBool,
    ) -> Result<u64, Error> {
        self.count_until(database, comment, Stop::Cancel(cancelled))
            .await
    }

    /// The exact number of matching documents, until `stop` ends the count.
    pub async fn count_until(
        &self,
        database: &Database,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<u64, Error> {
        running(stop.flag())?;
        let collection = database.collection::<BsonDocument>(&self.collection);
        let mut count = collection
            .count_documents(self.predicate.clone())
            .collation(Collation::builder().locale("simple").build())
            .comment(Bson::String(comment.to_owned()));
        match stop.max_time() {
            Some(time) => {
                count = count.max_time(time);
                crate::bounded(async { Ok(count.await?) }).await
            }
            None => Ok(count.await?),
        }
    }

    /// The collection's document count from its metadata, without a filter.
    pub async fn estimate(&self, database: &Database) -> Result<u64, Error> {
        Ok(database
            .collection::<BsonDocument>(&self.collection)
            .estimated_document_count()
            .max_time(SERVER_TIME)
            .await?)
    }
}

/// Stops this user's server operations tagged with `comment`. Users may always list and
/// stop their own operations. Each server call has a time limit, so a server that stops
/// answering cannot hold a cancel.
pub async fn cancel(database: &Database, comment: &str) -> Result<usize, Error> {
    let admin = database.client().database("admin");
    let limited = |command: BsonDocument| {
        let admin = admin.clone();
        async move {
            tokio::time::timeout(SERVER_TIME, admin.run_command(command))
                .await
                .map_err(|_| Error::TimedOut)?
                .map_err(Error::from)
        }
    };
    let reply =
        limited(doc! { "currentOp": true, "$ownOps": true, "command.comment": comment }).await?;
    let operations = reply
        .get_array("inprog")
        .map_err(|_| Error::InvalidResponse)?;
    let mut stopped = 0;
    for operation in operations {
        let Some(id) = operation.as_document().and_then(|op| op.get("opid")) else {
            continue;
        };
        limited(doc! { "killOp": 1, "op": id.clone() }).await?;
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

#[cfg(test)]
mod multikey_tests {
    use super::{explain_rules_out_arrays as rules_out, indexes_rule_out_arrays};
    use mongodb::bson::{Bson, Document as BsonDocument, doc};
    use std::cell::RefCell;

    /// An index scan as the explain reports it, with the given multikey fields.
    fn scan(fields: BsonDocument) -> BsonDocument {
        let mut stage = doc! { "stage": "IXSCAN", "indexName": "label_1" };
        stage.extend(fields);
        stage
    }

    fn classic(scan: BsonDocument) -> BsonDocument {
        doc! { "queryPlanner": { "winningPlan": {
            "stage": "LIMIT",
            "inputStage": { "stage": "FETCH", "inputStage": scan },
        }, "rejectedPlans": [] } }
    }

    #[test]
    fn the_classic_shape_is_read_at_any_depth() {
        let plain = scan(doc! { "isMultiKey": false, "multiKeyPaths": { "label": [] } });
        assert!(rules_out(&classic(plain), "label_1", "label"));
        let multikey = scan(doc! { "isMultiKey": true, "multiKeyPaths": { "label": ["label"] } });
        assert!(!rules_out(&classic(multikey), "label_1", "label"));
    }

    #[test]
    fn the_slot_based_shape_is_read_under_query_plan() {
        let plain = scan(doc! { "isMultiKey": false, "multiKeyPaths": { "label": [] } });
        let explained = doc! { "queryPlanner": { "winningPlan": {
            "queryPlan": { "stage": "LIMIT", "inputStage": { "stage": "FETCH", "inputStage": plain } },
            "slotBasedPlan": { "slots": "$$RESULT=s5", "stages": "[2] limit 1" },
        } } };
        assert!(rules_out(&explained, "label_1", "label"));
    }

    /// Each shard keeps its own multikey marks: one multikey shard keeps the probe, and
    /// so does any sharded plan, whatever its shards report.
    #[test]
    fn a_sharded_plan_keeps_the_probe() {
        let shard = |paths: Vec<&str>| {
            doc! { "shardName": "s", "winningPlan": {
                "stage": "LIMIT",
                "inputStage": scan(doc! { "isMultiKey": !paths.is_empty(), "multiKeyPaths": { "label": paths } }),
            } }
        };
        let two = |a, b| {
            doc! { "queryPlanner": { "winningPlan": {
                "stage": "SHARD_MERGE", "shards": [shard(a), shard(b)],
            } } }
        };
        assert!(!rules_out(&two(vec![], vec!["label"]), "label_1", "label"));
        assert!(!rules_out(&two(vec!["label"], vec![]), "label_1", "label"));
        assert!(!rules_out(&two(vec![], vec![]), "label_1", "label"));
    }

    /// Without per-path data the index-wide flag decides; it is stricter.
    #[test]
    fn a_scan_with_only_is_multikey_uses_it() {
        assert!(rules_out(
            &classic(scan(doc! { "isMultiKey": false })),
            "label_1",
            "label"
        ));
        assert!(!rules_out(
            &classic(scan(doc! { "isMultiKey": true })),
            "label_1",
            "label"
        ));
    }

    #[test]
    fn a_scan_without_the_field_or_any_flag_keeps_the_probe() {
        let other = scan(doc! { "isMultiKey": false, "multiKeyPaths": { "_id": [] } });
        assert!(!rules_out(&classic(other), "label_1", "label"));
        assert!(!rules_out(&classic(scan(doc! {})), "label_1", "label"));
        // No scan of this index at all.
        let elsewhere =
            doc! { "stage": "IXSCAN", "indexName": "other", "multiKeyPaths": { "label": [] } };
        assert!(!rules_out(&classic(elsewhere), "label_1", "label"));
        assert!(!rules_out(&doc! { "queryPlanner": {} }, "label_1", "label"));
    }

    /// Every scan of the index must agree, as when a plan lists it more than once.
    #[test]
    fn every_scan_of_the_index_must_say_not_multikey() {
        let plain = scan(doc! { "multiKeyPaths": { "label": [] } });
        let marked = scan(doc! { "multiKeyPaths": { "label": ["label"] } });
        let explained = doc! { "queryPlanner": { "winningPlan": {
            "stage": "OR", "inputStages": [plain.clone(), marked],
        } } };
        assert!(!rules_out(&explained, "label_1", "label"));
        let explained = doc! { "queryPlanner": { "winningPlan": {
            "stage": "OR", "inputStages": [plain.clone(), plain],
        } } };
        assert!(rules_out(&explained, "label_1", "label"));
    }

    /// The explains of `label_1` and `label_id`, answered from `answers` in order.
    async fn checked(answers: Vec<Option<BsonDocument>>) -> (bool, Vec<String>) {
        let indexes: Vec<Bson> = vec![
            doc! { "name": "_id_", "key": { "_id": 1 } }.into(),
            doc! { "name": "label_1", "key": { "label": 1 } }.into(),
            doc! { "name": "label_id", "key": { "label": 1, "_id": 1 } }.into(),
        ];
        let asked = RefCell::new(vec![]);
        let answers = RefCell::new(answers.into_iter());
        let ruled_out = indexes_rule_out_arrays(&indexes, "label", |name| {
            asked.borrow_mut().push(name.to_owned());
            std::future::ready(answers.borrow_mut().next().flatten())
        })
        .await;
        (ruled_out, asked.into_inner())
    }

    fn plan(index: &str, paths: Vec<&str>) -> BsonDocument {
        classic(doc! { "stage": "IXSCAN", "indexName": index, "multiKeyPaths": { "label": paths } })
    }

    /// A failed or timed-out explain ends the check, so the next index is not explained.
    #[tokio::test]
    async fn a_failed_explain_stops_the_index_check() {
        let (ruled_out, asked) = checked(vec![None, Some(plan("label_id", vec![]))]).await;
        assert!(!ruled_out);
        assert_eq!(asked, ["label_1"]);
    }

    /// An explain that answers "multikey" or "unknown" moves on to the next index.
    #[tokio::test]
    async fn an_answered_explain_moves_to_the_next_index() {
        let (ruled_out, asked) = checked(vec![
            Some(plan("label_1", vec!["label"])),
            Some(plan("label_id", vec![])),
        ])
        .await;
        assert!(ruled_out);
        assert_eq!(asked, ["label_1", "label_id"]);
        let (ruled_out, asked) = checked(vec![Some(plan("label_1", vec![]))]).await;
        assert!(ruled_out);
        assert_eq!(asked, ["label_1"]);
    }
}
