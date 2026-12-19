//! Table Data pages read by key in both directions. Every page is one bounded `find`
//! ordered by the chosen field and then `_id`. A page boundary is the order values of
//! its first or last document; the server compares them in BSON order with `$expr`,
//! which uses the `_id` index for the default order.
//!
//! A sort field that holds an array is refused: find sorts an array by its smallest or
//! largest element, while `$expr` compares the whole array, so the two orders disagree.
//!
//! `$expr` gives the index no bounds, so a page far from both ends of a sorted order
//! would read every index entry before it. When the sort field has an index whose key
//! pattern is exactly the field and `_id`, both ascending or both descending, with the
//! simple collation and no multikey path, a page that starts at a boundary is hinted to
//! that index and its scan starts at the boundary through `min` (inclusive) or `max`
//! (exclusive), in the index's own key order. The `$expr` keyset stays the filter, so
//! the bounds only shorten the scan and never decide which documents a page holds.
use crate::{Error, SERVER_TIME, document, filter, grid, pages::Pages};
use datastratum_core::{
    Document, MONGO_MAX_PAGE_ROWS, MongoEqualityFilter, MongoGridQuery, MongoPageEnd,
};
use mongodb::{
    Database,
    bson::{Bson, Document as BsonDocument, RawDocument, doc, oid::ObjectId},
    options::{Collation, Hint},
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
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
    /// The index that bounds pages of this order, found by the same check.
    key_index: Mutex<Option<KeyIndex>>,
    /// Test builds only: read without bounds, as before they existed.
    #[cfg(feature = "test-hooks")]
    unbounded: AtomicBool,
}

/// Whether a bounded find that failed with `error` is read again without bounds: on any
/// server error but Cancel (11601, 237) and a time limit (50, and 262 for an exceeded
/// time limit), which end an unbounded read too. Any other error, a transient replica
/// set one included, makes the order read without bounds from then on. The index may have been dropped, hidden or replaced after the check, or a
/// second index of the same key pattern may make the hint ambiguous; the server then
/// answers BadValue (2), IndexNotFound (27), 51174 for another collation, or another
/// code. The read without bounds is always correct, and costs one page read.
fn retry_unbounded(error: &Error) -> bool {
    matches!(error, Error::Server(code) if !matches!(code, 11601 | 237 | 50 | 262))
}

/// One page's find. `index` is the hinted key pattern and its `min` and `max`.
struct Plan {
    filter: BsonDocument,
    sort: BsonDocument,
    index: Option<(BsonDocument, Option<BsonDocument>, Option<BsonDocument>)>,
}

/// An index whose key pattern is exactly the sort field and `_id`, both ascending or
/// both descending (`{field: 1, _id: 1}` or `{field: -1, _id: -1}`), with the simple
/// collation, that the array check found holding no multikey path for the field. Its
/// keys are in the order the sort and the `$expr` keyset compare, so a page hinted to it
/// can start its scan at the boundary.
/// Pages hint the index by its key pattern, not its name, so an index replaced under the
/// same name with another pattern is not used with bounds built for this one.
#[derive(Clone, Debug, PartialEq)]
struct KeyIndex {
    name: String,
    /// The key pattern as the index listing gives it.
    key: BsonDocument,
    /// The pattern is `{field: -1, _id: -1}`.
    descending: bool,
}

/// Whether a key pattern's value is ascending (`Some(false)`) or descending (`Some(true)`).
fn direction(value: &Bson) -> Option<bool> {
    match value {
        Bson::Int32(1) | Bson::Int64(1) => Some(false),
        Bson::Int32(-1) | Bson::Int64(-1) => Some(true),
        Bson::Double(n) if *n == 1.0 => Some(false),
        Bson::Double(n) if *n == -1.0 => Some(true),
        _ => None,
    }
}

/// Whether two key patterns have the same fields in the same order and directions,
/// whatever numeric type spells each direction.
fn same_pattern(a: &BsonDocument, b: &BsonDocument) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((a_name, a_value), (b_name, b_value))| {
                a_name == b_name
                    && direction(a_value).is_some()
                    && direction(a_value) == direction(b_value)
            })
}

/// The index of `index`'s listing that has the key pattern of a [`KeyIndex`] for `field`.
fn key_index(index: &BsonDocument, field: &str) -> Option<KeyIndex> {
    let key = index.get_document("key").ok()?;
    let mut parts = key.iter();
    let (first, first_direction) = parts.next()?;
    let (second, second_direction) = parts.next()?;
    if parts.next().is_some() || first != field || second != "_id" {
        return None;
    }
    let descending = direction(first_direction)?;
    if direction(second_direction)? != descending {
        return None;
    }
    if let Ok(collation) = index.get_document("collation")
        && collation.get_str("locale") != Ok("simple")
    {
        return None;
    }
    Some(KeyIndex {
        name: index.get_str("name").ok()?.to_owned(),
        key: key.clone(),
        descending,
    })
}

/// The boundary's sort value as the keyset compares it: a missing field is null.
fn sort_value(bound: &Bound) -> Bson {
    bound.sort.clone().unwrap_or(Bson::Null)
}

/// A top-level field as an aggregation value, missing read as null, as find's sort and
/// an index read it. A stored `undefined` stays `undefined`: the sort and the index order
/// it below null, and so does `$expr`, while `$ifNull` would turn it into null and put
/// those documents among the nulls. A sort field never contains a period or starts with
/// `$`, so a plain field path reads it on any server version; a name with `$` elsewhere
/// is read with `$getField` (MongoDB 5.0 or later).
fn field(name: &str) -> Bson {
    let value = if name.contains('$') {
        Bson::Document(doc! { "$getField": { "field": { "$literal": name }, "input": "$$ROOT" } })
    } else {
        Bson::String(format!("${name}"))
    };
    Bson::Document(doc! { "$cond": [
        { "$eq": [{ "$type": value.clone() }, "missing"] },
        Bson::Null,
        value,
    ] })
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

/// Collects every index scan in an explained plan that `wanted` accepts: one per shard on
/// a sharded collection, where each shard keeps its own multikey marks. The scan may sit
/// at any depth, as the plan's shape differs between the classic and the slot-based
/// engine.
fn index_scans<'a>(
    plan: &'a Bson,
    wanted: &dyn Fn(&BsonDocument) -> bool,
    found: &mut Vec<&'a BsonDocument>,
) {
    match plan {
        Bson::Document(stage) => {
            if stage.get_str("stage") == Ok("IXSCAN") && wanted(stage) {
                found.push(stage);
                return;
            }
            for value in stage.values() {
                index_scans(value, wanted, found);
            }
        }
        Bson::Array(values) => {
            for value in values {
                index_scans(value, wanted, found);
            }
        }
        _ => {}
    }
}

/// A scan's multikey answer for `field`: None when its `multiKeyPaths` does not list the
/// field, or when it reports neither `multiKeyPaths` nor `isMultiKey`.
fn multikey(scan: &BsonDocument, field: &str) -> Option<bool> {
    match scan.get_document("multiKeyPaths") {
        Ok(paths) => paths.get_array(field).ok().map(|path| !path.is_empty()),
        Err(_) => scan.get_bool("isMultiKey").ok(),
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

/// Explains, one by one, the listed indexes that cover every document with `field` as
/// their first key, until one rules out arrays, and returns that index. Indexes with the
/// key pattern of a [`KeyIndex`] go first, so the one that rules arrays out can also
/// bound the pages. An explain that fails or times out ends the check: a server that is
/// stuck or refusing then costs one wait before the probe, not one per index.
async fn indexes_rule_out_arrays<'a, F, Explained>(
    indexes: &'a [Bson],
    field: &str,
    mut explain: F,
) -> Option<&'a BsonDocument>
where
    F: FnMut(&str) -> Explained,
    Explained: std::future::Future<Output = Option<BsonDocument>>,
{
    let mut candidates: Vec<&BsonDocument> = indexes
        .iter()
        .filter_map(Bson::as_document)
        .filter(|index| covers_all(index, field))
        .collect();
    candidates.sort_by_key(|index| key_index(index, field).is_none());
    for index in candidates {
        let Ok(index_name) = index.get_str("name") else {
            continue;
        };
        let explained = explain(index_name).await?;
        if explain_rules_out_arrays(&explained, index_name, field) {
            return Some(index);
        }
    }
    None
}

/// Whether an explain of a query hinted to `index` proves that no document holds an array
/// at `field`: it is not a sharded plan, it has at least one scan of the index, and every
/// such scan reports the field as not multikey. Anything else keeps the probe.
fn explain_rules_out_arrays(explained: &BsonDocument, index: &str, field: &str) -> bool {
    let plan = Bson::Document(explained.clone());
    if sharded(&plan) {
        return false;
    }
    let mut found = Vec::new();
    index_scans(
        &plan,
        &|scan| scan.get_str("indexName") == Ok(index),
        &mut found,
    );
    !found.is_empty()
        && found
            .iter()
            .all(|scan| multikey(scan, field) == Some(false))
}

/// Whether the explain of a bounded page's find, hinted by `key`, shows that the bounds
/// still hold: it is not a sharded plan, and it scans an index with that key pattern
/// that reports itself as not partial and `field` as not multikey, in every scan. A scan
/// that reports neither keeps the bounds off.
fn explain_keeps_bounds(explained: &BsonDocument, key: &BsonDocument, field: &str) -> bool {
    let plan = Bson::Document(explained.clone());
    if sharded(&plan) {
        return false;
    }
    let mut found = Vec::new();
    let pattern = |scan: &BsonDocument| {
        scan.get_document("keyPattern")
            .is_ok_and(|scanned| same_pattern(scanned, key))
    };
    index_scans(&plan, &pattern, &mut found);
    !found.is_empty()
        && found.iter().all(|scan| {
            multikey(scan, field) == Some(false) && scan.get_bool("isPartial") == Ok(false)
        })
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
            key_index: Mutex::new(None),
            #[cfg(feature = "test-hooks")]
            unbounded: AtomicBool::new(false),
        })
    }

    /// Test builds only: read this order without index bounds, as before they existed.
    #[cfg(feature = "test-hooks")]
    pub fn read_unbounded(&self, unbounded: bool) {
        self.unbounded.store(unbounded, Ordering::Release);
    }

    /// Test builds only: the index that bounds this order's pages, if any.
    #[cfg(feature = "test-hooks")]
    pub fn bounding_index(&self) -> Option<String> {
        self.bounding().map(|index| index.name)
    }

    fn bounding(&self) -> Option<KeyIndex> {
        #[cfg(feature = "test-hooks")]
        if self.unbounded.load(Ordering::Acquire) {
            return None;
        }
        self.sort.as_ref()?;
        self.key_index
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn forget_index(&self) {
        *self.key_index.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The `min` or `max` that starts a scan of `index` at `bound`, for a page that reads
    /// after (or with `inclusive`, at or after) it in reading order. `min` is inclusive and
    /// `max` exclusive, both in the index's own key order, so:
    /// - a scan up the index starts at `min` = the boundary; for a strict page the
    ///   boundary document itself is read and left out by the keyset filter;
    /// - a scan down the index starts below `max` = the boundary, which leaves the
    ///   boundary out as a strict page needs; an inclusive page puts the top of the
    ///   boundary's sort value in `max` instead (`_id` MaxKey, or MinKey in a descending
    ///   index), so it also reads that value's documents above the boundary, which the
    ///   keyset filter leaves out.
    ///
    /// None, for a page read without bounds, when the boundary's own `_id` is that top: a
    /// `max` of `_id` MaxKey (or MinKey in a descending index) is exclusive, so it would
    /// leave out the inclusive page's own first document.
    fn index_bounds(
        &self,
        index: &KeyIndex,
        bound: &Bound,
        reverse: bool,
        inclusive: bool,
    ) -> Option<(Option<BsonDocument>, Option<BsonDocument>)> {
        let (name, descending) = self.sort.as_ref()?;
        // The reading order is ascending when the sort and the page agree.
        let ascending = *descending == reverse;
        let up = ascending != index.descending;
        let key = |id: Bson| {
            let mut key = BsonDocument::new();
            key.insert(name.clone(), sort_value(bound));
            key.insert("_id", id);
            key
        };
        let top = if index.descending {
            Bson::MinKey
        } else {
            Bson::MaxKey
        };
        if up {
            Some((Some(key(bound.id.clone())), None))
        } else if !inclusive {
            Some((None, Some(key(bound.id.clone()))))
        } else if bound.id == top {
            None
        } else {
            Some((None, Some(key(top))))
        }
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
            values.push(sort_value(bound));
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
        if let Some(index) = self
            .index_rules_out_arrays(database, name, comment, stop)
            .await
        {
            *self.key_index.lock().unwrap_or_else(|e| e.into_inner()) = key_index(&index, name);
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
    /// error included, leaves the decision to the probe. Returns the index that showed it.
    async fn index_rules_out_arrays(
        &self,
        database: &Database,
        name: &str,
        comment: &str,
        stop: Stop<'_>,
    ) -> Option<BsonDocument> {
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
        let listed = run(doc! { "listIndexes": &self.collection }).await?;
        let indexes = listed
            .get_document("cursor")
            .and_then(|cursor| cursor.get_array("firstBatch"))
            .ok()?;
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
        .cloned()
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
        let start = self.start(database, window, comment, stop).await?;
        let index = start.as_ref().and_then(|_| self.bounding());
        running(cancelled)?;
        let mut plan = self.plan(start.as_ref(), reverse, index.as_ref());
        if plan.index.is_some()
            && !self
                .still_bounds(database, &plan, limit, comment, stop)
                .await
        {
            // A Cancel that stopped the explain ends the read and keeps the index.
            // Otherwise the index is multikey, partial, gone or replaced, or the explain
            // failed: this order reads without bounds from now on, as when no index
            // qualified, and a boundary that holds an array is refused as before.
            running(cancelled)?;
            self.forget_index();
            plan = self.plan(start.as_ref(), reverse, None);
        }
        let bounded = plan.index.is_some();
        let (mut documents, end) = match self.find_page(database, plan, limit, comment, stop).await
        {
            Err(error) if bounded && retry_unbounded(&error) => {
                // The index went or changed between the recheck and the find.
                self.forget_index();
                running(cancelled)?;
                let plan = self.plan(start.as_ref(), reverse, None);
                self.find_page(database, plan, limit, comment, stop).await?
            }
            read => read?,
        };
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

    /// Before a bounded page, rechecks that its index still bounds it, with the
    /// `queryPlanner` explain of the page's own find: one round trip, and no document is
    /// read. The array check ran once, before the first page; an array written into the
    /// field since then marks the index multikey, and the page is then read without
    /// bounds, which refuses the order at a boundary that holds an array as before. Each
    /// shard keeps its own marks, so a sharded plan also reads without bounds, and so does
    /// an explain that fails, times out or starts after a cancel. An array written between
    /// this explain and the find is not seen, as one written after the first check is not.
    async fn still_bounds(
        &self,
        database: &Database,
        plan: &Plan,
        limit: u16,
        comment: &str,
        stop: Stop<'_>,
    ) -> bool {
        let (Some((field, _)), Some((key, min, max))) = (&self.sort, &plan.index) else {
            return false;
        };
        let mut find = doc! {
            "find": &self.collection, "filter": plan.filter.clone(), "sort": plan.sort.clone(),
            "collation": { "locale": "simple" }, "hint": key.clone(),
            "limit": i64::from(limit) + 1,
        };
        if let Some(min) = min {
            find.insert("min", min.clone());
        }
        if let Some(max) = max {
            find.insert("max", max.clone());
        }
        let mut run = database.run_command(doc! {
            "explain": find, "verbosity": "queryPlanner",
            "comment": comment, "maxTimeMS": SERVER_TIME.as_millis() as i64,
        });
        if let Some(criteria) = database.selection_criteria() {
            run = run.selection_criteria(criteria.clone());
        }
        if stop.flag().load(Ordering::Acquire) {
            return false;
        }
        match tokio::time::timeout(SERVER_TIME, run).await {
            Ok(Ok(explained)) => explain_keeps_bounds(&explained, key, field),
            _ => false,
        }
    }

    /// The boundary a page starts at, and whether the page includes it.
    async fn start(
        &self,
        database: &Database,
        window: &Window,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<Option<(Bound, bool)>, Error> {
        Ok(match window {
            Window::First | Window::Last => None,
            Window::After(bound) | Window::Before(bound) => Some((bound.clone(), false)),
            Window::From(bound) => Some((bound.clone(), true)),
            Window::Key(id) => {
                running(stop.flag())?;
                let found = self
                    .find_one(database, doc! { "_id": id.clone() }, comment, stop)
                    .await?;
                Some((found.ok_or(Error::KeyNotFound)?, true))
            }
        })
    }

    /// The find of one page: the keyset filter from `start`, the order, and, with `index`,
    /// the hint and the bound that starts the scan at the boundary.
    fn plan(&self, start: Option<&(Bound, bool)>, reverse: bool, index: Option<&KeyIndex>) -> Plan {
        let extra = start.map(|(bound, inclusive)| self.keyset(bound, reverse, *inclusive));
        #[allow(unused_mut)]
        let mut filter = self.filter(extra);
        #[cfg(feature = "test-hooks")]
        if SLOW_READ.get().is_some_and(|slow| slow(&self.collection)) {
            filter = doc! { "$and": [filter, {
                "$where": "function() { sleep(1000); return false; }"
            }] };
        }
        let index = match (index, start) {
            (Some(index), Some((bound, inclusive))) => self
                .index_bounds(index, bound, reverse, *inclusive)
                .map(|(min, max)| (index.key.clone(), min, max)),
            _ => None,
        };
        Plan {
            filter,
            sort: self.ordering(reverse),
            index,
        }
    }

    async fn find_page(
        &self,
        database: &Database,
        plan: Plan,
        limit: u16,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<(Vec<Document>, MongoPageEnd), Error> {
        let collection = database.collection::<mongodb::bson::RawDocumentBuf>(&self.collection);
        let mut find = collection
            .find(plan.filter)
            .sort(plan.sort)
            .collation(Collation::builder().locale("simple").build())
            .limit(i64::from(limit) + 1)
            .batch_size(u32::from(limit) + 1)
            .allow_disk_use(false)
            .comment(Bson::String(comment.to_owned()));
        if let Some((key, min, max)) = plan.index {
            find = find.hint(Hint::Keys(key));
            if let Some(min) = min {
                find = find.min(min);
            }
            if let Some(max) = max {
                find = find.max(max);
            }
        }
        if let Some(time) = stop.max_time() {
            find = find.max_time(time);
        }
        let cursor = find.await?;
        Pages::new(cursor)
            .read_unbounded(limit, document::project)
            .await
    }

    /// Test builds only: the `executionStats` explain of the find that reads this page.
    #[cfg(feature = "test-hooks")]
    pub async fn explain(
        &self,
        database: &Database,
        window: &Window,
        limit: u16,
    ) -> Result<BsonDocument, Error> {
        self.refuse_arrays(database, "explain", Stop::Bounded)
            .await?;
        let reverse = matches!(window, Window::Before(_) | Window::Last);
        let start = self
            .start(database, window, "explain", Stop::Bounded)
            .await?;
        let index = start.as_ref().and_then(|_| self.bounding());
        let plan = self.plan(start.as_ref(), reverse, index.as_ref());
        let mut find = doc! {
            "find": &self.collection, "filter": plan.filter, "sort": plan.sort,
            "collation": { "locale": "simple" }, "limit": i64::from(limit) + 1,
        };
        if let Some((key, min, max)) = plan.index {
            find.insert("hint", key);
            if let Some(min) = min {
                find.insert("min", min);
            }
            if let Some(max) = max {
                find.insert("max", max);
            }
        }
        Ok(database
            .run_command(doc! { "explain": find, "verbosity": "executionStats" })
            .await?)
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

    /// The explains of `label_id` and `label_1`, answered from `answers` in order. The
    /// index with the key pattern of a page bound is asked first.
    async fn checked(answers: Vec<Option<BsonDocument>>) -> (Option<String>, Vec<String>) {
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
        .await
        .map(|index| index.get_str("name").unwrap().to_owned());
        (ruled_out, asked.into_inner())
    }

    fn plan(index: &str, paths: Vec<&str>) -> BsonDocument {
        classic(doc! { "stage": "IXSCAN", "indexName": index, "multiKeyPaths": { "label": paths } })
    }

    /// A failed or timed-out explain ends the check, so the next index is not explained.
    #[tokio::test]
    async fn a_failed_explain_stops_the_index_check() {
        let (ruled_out, asked) = checked(vec![None, Some(plan("label_1", vec![]))]).await;
        assert_eq!(ruled_out, None);
        assert_eq!(asked, ["label_id"]);
    }

    /// An explain that answers "multikey" or "unknown" moves on to the next index.
    #[tokio::test]
    async fn an_answered_explain_moves_to_the_next_index() {
        let (ruled_out, asked) = checked(vec![
            Some(plan("label_id", vec!["label"])),
            Some(plan("label_1", vec![])),
        ])
        .await;
        assert_eq!(ruled_out.as_deref(), Some("label_1"));
        assert_eq!(asked, ["label_id", "label_1"]);
        let (ruled_out, asked) = checked(vec![Some(plan("label_id", vec![]))]).await;
        assert_eq!(ruled_out.as_deref(), Some("label_id"));
        assert_eq!(asked, ["label_id"]);
    }
}

#[cfg(test)]
mod bound_tests {
    use super::{Bound, Error, Grid, KeyIndex, explain_keeps_bounds, key_index, retry_unbounded};
    use datastratum_core::{MongoGridQuery, MongoGridSort};
    use mongodb::bson::{Bson, doc};

    #[test]
    fn only_the_field_and_id_in_one_direction_with_the_simple_collation_bound_pages() {
        let index = |key| doc! { "name": "i", "key": key };
        let found = |key: mongodb::bson::Document, descending| {
            Some(KeyIndex {
                name: "i".into(),
                key,
                descending,
            })
        };
        let up = found(doc! { "v": 1, "_id": 1 }, false);
        assert_eq!(key_index(&index(doc! { "v": 1, "_id": 1 }), "v"), up);
        assert_eq!(
            key_index(&index(doc! { "v": 1_i64, "_id": 1.0 }), "v"),
            found(doc! { "v": 1_i64, "_id": 1.0 }, false)
        );
        assert_eq!(
            key_index(&index(doc! { "v": -1, "_id": -1 }), "v"),
            found(doc! { "v": -1, "_id": -1 }, true)
        );
        for key in [
            doc! { "v": 1 },
            doc! { "v": 1, "_id": -1 },
            doc! { "_id": 1, "v": 1 },
            doc! { "v": 1, "_id": 1, "w": 1 },
            doc! { "v": 1, "w": 1 },
            doc! { "w": 1, "_id": 1 },
            doc! { "v": "hashed", "_id": 1 },
            doc! { "v": 2, "_id": 2 },
        ] {
            assert_eq!(key_index(&index(key.clone()), "v"), None, "{key}");
        }
        let mut simple = index(doc! { "v": 1, "_id": 1 });
        simple.insert("collation", doc! { "locale": "simple" });
        assert_eq!(key_index(&simple, "v"), up);
        let mut english = index(doc! { "v": 1, "_id": 1 });
        english.insert("collation", doc! { "locale": "en", "strength": 2 });
        assert_eq!(key_index(&english, "v"), None);
    }

    /// The bound each read gets, for both key patterns and both sort directions: a scan up
    /// the index starts at `min`, a scan down it at `max`.
    #[test]
    fn each_direction_starts_its_scan_at_the_boundary() {
        let bound = Bound {
            sort: Some(Bson::Int32(5)),
            id: Bson::Int32(9),
        };
        let at = |id: Bson| Some(doc! { "v": 5, "_id": id });
        let pattern = |descending| KeyIndex {
            name: "i".into(),
            key: if descending {
                doc! { "v": -1, "_id": -1 }
            } else {
                doc! { "v": 1, "_id": 1 }
            },
            descending,
        };
        for (sort_descending, index_descending, reverse, inclusive, min, max) in [
            // {v: 1, _id: 1}, ascending sort: Next up from the boundary, Previous down.
            (false, false, false, false, at(Bson::Int32(9)), None),
            (false, false, true, false, None, at(Bson::Int32(9))),
            (false, false, false, true, at(Bson::Int32(9)), None),
            // {v: 1, _id: 1}, descending sort: Next down, Previous up; Go to and Refresh
            // include the boundary, so `max` takes the top of its value.
            (true, false, false, false, None, at(Bson::Int32(9))),
            (true, false, true, false, at(Bson::Int32(9)), None),
            (true, false, false, true, None, at(Bson::MaxKey)),
            // {v: -1, _id: -1}: the same with the index's order reversed.
            (false, true, false, false, None, at(Bson::Int32(9))),
            (false, true, true, false, at(Bson::Int32(9)), None),
            (false, true, false, true, None, at(Bson::MinKey)),
            (true, true, false, false, at(Bson::Int32(9)), None),
            (true, true, true, false, None, at(Bson::Int32(9))),
            (true, true, false, true, at(Bson::Int32(9)), None),
        ] {
            let query = MongoGridQuery {
                sort: Some(MongoGridSort {
                    field: "v".into(),
                    descending: sort_descending,
                }),
                comparison: None,
            };
            let grid = Grid::new("c", None, Some(&query)).unwrap();
            let got = grid.index_bounds(&pattern(index_descending), &bound, reverse, inclusive);
            assert_eq!(
                got,
                Some((min, max)),
                "sort descending {sort_descending}, index descending {index_descending}, reverse {reverse}, inclusive {inclusive}"
            );
        }
        // A missing sort value is the index's null.
        let missing = Bound {
            sort: None,
            id: Bson::Int32(1),
        };
        let query = MongoGridQuery {
            sort: Some(MongoGridSort {
                field: "v".into(),
                descending: false,
            }),
            comparison: None,
        };
        let grid = Grid::new("c", None, Some(&query)).unwrap();
        assert_eq!(
            grid.index_bounds(&pattern(false), &missing, false, false)
                .unwrap()
                .0,
            Some(doc! { "v": Bson::Null, "_id": 1 })
        );
    }

    /// An inclusive page scanned down the index from a boundary whose `_id` is the top of
    /// its value (MaxKey in `{v: 1, _id: 1}`, MinKey in `{v: -1, _id: -1}`) reads without
    /// bounds, as `max` is exclusive. Strict pages, and the other sentinel, keep them.
    #[test]
    fn a_boundary_at_the_top_of_its_value_reads_without_bounds() {
        let at = |id| Bound {
            sort: Some(Bson::Int32(5)),
            id,
        };
        let grid = |descending| {
            Grid::new(
                "c",
                None,
                Some(&MongoGridQuery {
                    sort: Some(MongoGridSort {
                        field: "v".into(),
                        descending,
                    }),
                    comparison: None,
                }),
            )
            .unwrap()
        };
        let index = |descending| KeyIndex {
            name: "i".into(),
            key: doc! {},
            descending,
        };
        // {v: 1, _id: 1} read in a descending sort; {v: -1, _id: -1} in an ascending one.
        for (sort_descending, index_descending, top, other) in [
            (true, false, Bson::MaxKey, Bson::MinKey),
            (false, true, Bson::MinKey, Bson::MaxKey),
        ] {
            let grid = grid(sort_descending);
            let index = index(index_descending);
            assert_eq!(
                grid.index_bounds(&index, &at(top.clone()), false, true),
                None
            );
            assert!(grid.index_bounds(&index, &at(top), false, false).is_some());
            assert!(grid.index_bounds(&index, &at(other), false, true).is_some());
        }
    }

    /// Only Cancel and the time limit end a bounded read that the server refused; any
    /// other server error reads the page again without bounds.
    #[test]
    fn a_refused_bounded_find_is_read_again_unless_cancelled_or_out_of_time() {
        for code in [2, 27, 291, 51174, 96] {
            assert!(retry_unbounded(&Error::Server(code)), "{code}");
        }
        for error in [
            Error::Server(11601),
            Error::Server(237),
            Error::Server(50),
            Error::Server(262),
            Error::Cancelled,
            Error::TimedOut,
            Error::Read,
        ] {
            assert!(!retry_unbounded(&error), "{error:?}");
        }
    }

    /// The recheck before each bounded page keeps the bounds only for a plan that scans an
    /// index of the hinted pattern, not partial, not multikey for the field, not sharded.
    #[test]
    fn the_recheck_keeps_bounds_only_for_a_plain_scan_of_the_pattern() {
        let key = doc! { "v": 1, "_id": 1 };
        let explained = |scan: mongodb::bson::Document| {
            doc! { "queryPlanner": { "winningPlan": {
                "stage": "LIMIT", "inputStage": { "stage": "FETCH", "inputStage": scan },
            } } }
        };
        let scan = |pattern: mongodb::bson::Document, paths: Vec<&str>, partial: bool| {
            doc! {
                "stage": "IXSCAN", "keyPattern": pattern, "indexName": "any",
                "isMultiKey": !paths.is_empty(), "multiKeyPaths": { "v": paths.clone(), "_id": [] },
                "isPartial": partial,
            }
        };
        assert!(explain_keeps_bounds(
            &explained(scan(doc! { "v": 1, "_id": 1 }, vec![], false)),
            &key,
            "v"
        ));
        // The same pattern spelled with other numeric types.
        assert!(explain_keeps_bounds(
            &explained(scan(doc! { "v": 1.0, "_id": 1_i64 }, vec![], false)),
            &key,
            "v"
        ));
        for (why, plan) in [
            (
                "multikey",
                explained(scan(doc! { "v": 1, "_id": 1 }, vec!["v"], false)),
            ),
            (
                "partial",
                explained(scan(doc! { "v": 1, "_id": 1 }, vec![], true)),
            ),
            (
                "another pattern",
                explained(scan(doc! { "v": 1, "_id": -1 }, vec![], false)),
            ),
            (
                "no scan",
                doc! { "queryPlanner": { "winningPlan": { "stage": "COLLSCAN" } } },
            ),
            (
                "sharded",
                doc! { "queryPlanner": { "winningPlan": { "stage": "SHARD_MERGE",
                "shards": [{ "winningPlan": scan(doc! { "v": 1, "_id": 1 }, vec![], false) }] } } },
            ),
        ] {
            assert!(!explain_keeps_bounds(&plan, &key, "v"), "{why}");
        }
        let only_flag =
            doc! { "stage": "IXSCAN", "keyPattern": { "v": 1, "_id": 1 }, "isMultiKey": true };
        assert!(!explain_keeps_bounds(&explained(only_flag), &key, "v"));
        // A scan that does not say whether its index is partial keeps the bounds off.
        let unsaid = doc! {
            "stage": "IXSCAN", "keyPattern": { "v": 1, "_id": 1 },
            "isMultiKey": false, "multiKeyPaths": { "v": [], "_id": [] },
        };
        assert!(!explain_keeps_bounds(&explained(unsaid), &key, "v"));
    }
}
