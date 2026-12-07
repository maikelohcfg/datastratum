//! Reviewed changes built from retained, authoritative BSON documents.
use crate::{Error, READ_TIME, SERVER_TIME, edit, filter, valid_collection};
use datastratum_core::{
    Document, MONGO_MAX_DOCUMENT_BYTES, MongoGridChangeKind, MongoGridDifference, MongoGridItem,
    MongoGridValue,
};
use mongodb::{
    bson::{Bson, Document as BsonDocument, RawDocument, doc, oid::ObjectId},
    options::{ReadPreference, SelectionCriteria},
};

const MAX_FIELDS: usize = 24;
const MAX_IDENTITY_BYTES: usize = 8192;
const MAX_GUARD_BYTES: usize = 512 * 1024;

pub(super) fn editable_field(field: &str) -> bool {
    !field.is_empty()
        && field.len() <= 255
        && !field.starts_with('$')
        && !field.contains('.')
        && !field.chars().any(char::is_control)
        && !field.chars().any(|c| matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}'))
}

fn json(value: &Bson) -> String {
    value.clone().into_canonical_extjson().to_string()
}

fn source(record: &Document) -> Result<BsonDocument, Error> {
    if record.bson.len() > MONGO_MAX_DOCUMENT_BYTES {
        return Err(Error::GridChange);
    }
    let raw = RawDocument::from_bytes(&record.bson).map_err(|_| Error::GridChange)?;
    BsonDocument::try_from(raw).map_err(|_| Error::GridChange)
}

fn field_of(source: &str, name: &str) -> Bson {
    Bson::Document(doc! { "$getField": { "field": { "$literal": name }, "input": source } })
}

fn native_kind(value: &Bson) -> &'static str {
    match value {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Array(_) => "array",
        Bson::Document(_) => "object",
        Bson::Boolean(_) => "bool",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Timestamp(_) => "timestamp",
        Bson::Binary(_) => "binData",
        Bson::ObjectId(_) => "objectId",
        Bson::DateTime(_) => "date",
        Bson::Symbol(_) => "symbol",
        Bson::Decimal128(_) => "decimal",
        Bson::Undefined => "undefined",
        Bson::MaxKey => "maxKey",
        Bson::MinKey => "minKey",
        Bson::DbPointer(_) => "dbPointer",
    }
}

fn exact(current: Bson, expected: &Bson, depth: u8, remaining: &mut usize) -> Result<Bson, Error> {
    if depth > 16 || *remaining == 0 {
        return Err(Error::GridChange);
    }
    *remaining -= 1;
    let test = match expected {
        Bson::Document(document) => {
            let names = document.keys().cloned().collect::<Vec<_>>();
            let mut tests = vec![Bson::Document(doc! { "$eq": [
                { "$map": { "input": { "$objectToArray": "$$value" }, "as": "entry", "in": "$$entry.k" }},
                { "$literal": names }
            ]})];
            for (name, value) in document {
                tests.push(exact(
                    field_of("$$value", name),
                    value,
                    depth + 1,
                    remaining,
                )?);
            }
            doc! { "$and": tests }
        }
        Bson::Array(array) => {
            let mut tests = vec![Bson::Document(
                doc! { "$eq":[{"$size":"$$value"},array.len() as i32] },
            )];
            for (index, value) in array.iter().enumerate() {
                tests.push(exact(
                    Bson::Document(doc! { "$arrayElemAt": ["$$value", index as i32] }),
                    value,
                    depth + 1,
                    remaining,
                )?);
            }
            doc! { "$and": tests }
        }
        Bson::Double(_) | Bson::Decimal128(_) => {
            // MongoDB's ordinary numeric comparison equates different BSON
            // types and decimal scales. Also compare the server's rendering.
            doc! { "$and": [
                {"$eq":["$$value",{"$literal":expected.clone()}]},
                {"$eq":[{"$toString":"$$value"},{"$toString":{"$literal":expected.clone()}}]}
            ]}
        }
        _ => doc! { "$eq": ["$$value", { "$literal": expected.clone() }] },
    };
    Ok(Bson::Document(doc! { "$let": {
        "vars": { "value": current },
        "in": { "$cond": [
            {"$eq":[{"$type":"$$value"},native_kind(expected)]},
            test,
            false
        ]}
    }}))
}

fn predicate(identity: &Bson, previous: Option<&BsonDocument>) -> Result<BsonDocument, Error> {
    let mut remaining = 384;
    let exact = match previous {
        Some(previous) => exact(
            Bson::String("$$ROOT".into()),
            &Bson::Document(previous.clone()),
            0,
            &mut remaining,
        )?,
        None => exact(Bson::String("$_id".into()), identity, 0, &mut remaining)?,
    };
    // Use the native _id index as a candidate selector and the typed guard to
    // distinguish BSON representations MongoDB's index comparison equates.
    let guard = doc! {"_id":{"$eq":identity.clone()}, "$expr":exact};
    if crate::document::encoded_size(&guard)? > MAX_GUARD_BYTES {
        return Err(Error::GridChange);
    }
    Ok(guard)
}

pub(super) fn encoded_identity(value: mongodb::bson::RawBsonRef<'_>) -> Option<String> {
    use std::fmt::Write;
    let mut wrapper = mongodb::bson::RawDocumentBuf::new();
    wrapper.append_ref("_id", value);
    if wrapper.as_bytes().len() * 2 > datastratum_core::MONGO_MAX_FILTER_BYTES - 5 {
        return None;
    }
    let mut text = String::from("bson:");
    for byte in wrapper.as_bytes() {
        write!(text, "{byte:02x}").ok()?;
    }
    Some(text)
}

pub(super) fn identity_predicate(text: &str) -> Result<BsonDocument, Error> {
    let value = if let Some(hex) = text.strip_prefix("bson:") {
        if hex.len() % 2 != 0
            || text.len() > datastratum_core::MONGO_MAX_FILTER_BYTES
            || !hex.is_ascii()
        {
            return Err(Error::Filter);
        }
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error::Filter)?;
        let raw = RawDocument::from_bytes(&bytes).map_err(|_| Error::Filter)?;
        let mut fields = raw.into_iter();
        let (name, value) = fields
            .next()
            .ok_or(Error::Filter)?
            .map_err(|_| Error::Filter)?;
        if name != "_id" || fields.next().is_some() {
            return Err(Error::Filter);
        }
        Bson::try_from(value).map_err(|_| Error::Filter)?
    } else {
        filter::scalar(text)?
    };
    predicate(&value, None).map_err(|_| Error::Filter)
}

pub struct Change {
    command: BsonDocument,
    review: MongoGridItem,
    identity: Bson,
    original: Option<BsonDocument>,
    proposed: Option<BsonDocument>,
}

impl Change {
    pub fn review(&self) -> &MongoGridItem {
        &self.review
    }

    pub fn update(
        collection: &str,
        record: &Document,
        fields: Vec<MongoGridValue>,
    ) -> Result<Self, Error> {
        let original = source(record)?;
        let id = original.get("_id").ok_or(Error::GridChange)?.clone();
        let guard = predicate(&id, Some(&original))?;
        let (updates, differences) = values(fields, Some(&original))?;
        let mut proposed = original.clone();
        for (name, value) in &updates {
            proposed.insert(name, value.clone());
        }
        let command = doc! { "update":collection,"ordered":true,"updates":[{"q":guard,"u":{"$set":updates},
        "multi":false,"upsert":false,"collation":{"locale":"simple"}}] };
        Self::new(
            command,
            id,
            MongoGridChangeKind::Update,
            differences,
            Some(original),
            Some(proposed),
        )
    }

    pub fn insert(collection: &str, fields: Vec<MongoGridValue>) -> Result<Self, Error> {
        let (mut document, mut differences) = values(fields, None)?;
        if !document.contains_key("_id") {
            let id = Bson::ObjectId(ObjectId::new());
            differences.insert(
                0,
                MongoGridDifference {
                    field: "_id".into(),
                    original: None,
                    proposed: json(&id),
                },
            );
            document.insert("_id", id);
        }
        let identity = document.get("_id").ok_or(Error::GridChange)?.clone();
        // MongoDB stores _id first, regardless of field order in the insert.
        document.remove("_id");
        let mut proposed = doc! {"_id":identity.clone()};
        proposed.extend(document);
        let command = doc! { "insert":collection,"ordered":true,"documents":[proposed.clone()] };
        Self::new(
            command,
            identity,
            MongoGridChangeKind::Insert,
            differences,
            None,
            Some(proposed),
        )
    }

    pub fn delete(collection: &str, record: &Document) -> Result<Self, Error> {
        let original = source(record)?;
        let id = original.get("_id").ok_or(Error::GridChange)?.clone();
        let guard = predicate(&id, Some(&original))?;
        let command = doc! { "delete":collection,"ordered":true,"deletes":[{"q":guard,"limit":1,"collation":{"locale":"simple"}}] };
        Self::new(
            command,
            id,
            MongoGridChangeKind::Delete,
            vec![],
            Some(original),
            None,
        )
    }

    fn new(
        mut command: BsonDocument,
        identity: Bson,
        kind: MongoGridChangeKind,
        differences: Vec<MongoGridDifference>,
        original: Option<BsonDocument>,
        proposed: Option<BsonDocument>,
    ) -> Result<Self, Error> {
        let display = json(&identity);
        if display.len() > MAX_IDENTITY_BYTES || predicate(&identity, None).is_err() {
            return Err(Error::GridChange);
        }
        command.insert("writeConcern", doc! {"w":1,"wtimeout":4000});
        command.insert("maxTimeMS", SERVER_TIME.as_millis() as i64);
        Ok(Self {
            command,
            review: MongoGridItem {
                identity: display,
                kind,
                differences,
            },
            identity,
            original,
            proposed,
        })
    }
}

fn values(
    fields: Vec<MongoGridValue>,
    original: Option<&BsonDocument>,
) -> Result<(BsonDocument, Vec<MongoGridDifference>), Error> {
    if fields.len() > MAX_FIELDS || (fields.is_empty() && original.is_some()) {
        return Err(Error::GridChange);
    }
    let mut values = BsonDocument::new();
    let mut differences = Vec::new();
    for field in fields {
        if !editable_field(&field.field)
            || original.is_some() && field.field == "_id"
            || values.contains_key(&field.field)
        {
            return Err(Error::GridChange);
        }
        let proposed = filter::scalar(&field.value_ejson)?;
        let before = original.and_then(|doc| doc.get(&field.field));
        if before.is_some_and(|value| json(value) == json(&proposed)) {
            return Err(Error::GridChange);
        }
        differences.push(MongoGridDifference {
            field: field.field.clone(),
            original: before.map(json),
            proposed: json(&proposed),
        });
        values.insert(field.field, proposed);
    }
    Ok((values, differences))
}

fn counted(reply: &BsonDocument) -> edit::EditOutcome {
    use edit::EditOutcome::*;
    if let Some(error) = reply.get("writeConcernError") {
        return Unknown {
            code: error.as_document().and_then(edit::code),
        };
    }
    let matched = edit::number(reply.get("n"));
    if let Some(errors) = reply.get("writeErrors") {
        if let Some(errors) = errors.as_array()
            && let [error] = errors.as_slice()
            && let Some(error) = error.as_document()
            && let Some(code) = edit::code(error)
            && edit::number(error.get("index")) == Some(0)
            && matched == Some(0)
        {
            return edit::rejected(code);
        }
        return Unknown { code: None };
    }
    match matched {
        Some(1) => Applied,
        Some(0) => Conflict,
        _ => Unknown { code: None },
    }
}

pub async fn apply(
    db: &edit::GuardedDatabase,
    collection: &str,
    change: &Change,
) -> edit::EditOutcome {
    if !valid_collection(collection) || collection.starts_with("system.") {
        return edit::EditOutcome::Rejected { code: None };
    }
    let result = tokio::time::timeout(
        READ_TIME,
        db.run_command(change.command.clone())
            .selection_criteria(SelectionCriteria::ReadPreference(ReadPreference::Primary)),
    )
    .await;
    match result {
        Ok(Ok(reply)) if matches!(change.review.kind, MongoGridChangeKind::Update) => {
            edit::receipt(&reply)
        }
        Ok(Ok(reply)) => counted(&reply),
        Ok(Err(cause)) => edit::failed(cause),
        Err(_) => edit::EditOutcome::Unknown { code: None },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Original,
    Proposed,
    Missing,
    Different,
}

pub async fn verify(
    db: &mongodb::Database,
    collection: &str,
    change: &Change,
) -> Result<Observation, Error> {
    let guard = predicate(&change.identity, None)?;
    crate::bounded(async {
        let server = db.run_command(doc! {"hello":1}).await?;
        if server.get_bool("isWritablePrimary") != Ok(true) {
            return Err(Error::PrimaryUnavailable);
        }
        let response = db
            .collection::<mongodb::bson::RawDocumentBuf>(collection)
            .find_one(guard)
            .collation(
                mongodb::options::Collation::builder()
                    .locale("simple")
                    .build(),
            )
            .selection_criteria(SelectionCriteria::ReadPreference(ReadPreference::Primary))
            .read_concern(mongodb::options::ReadConcern::linearizable())
            .max_time(SERVER_TIME)
            .await?;
        let Some(response) = response else {
            return Ok(Observation::Missing);
        };
        if response.as_bytes().len() > MONGO_MAX_DOCUMENT_BYTES {
            return Ok(Observation::Different);
        }
        let response =
            BsonDocument::try_from(response.as_ref()).map_err(|_| Error::InvalidResponse)?;
        if change
            .proposed
            .as_ref()
            .is_some_and(|proposed| same_document(proposed, &response))
        {
            Ok(Observation::Proposed)
        } else if change
            .original
            .as_ref()
            .is_some_and(|original| same_document(original, &response))
        {
            Ok(Observation::Original)
        } else {
            Ok(Observation::Different)
        }
    })
    .await
}

fn same_document(left: &BsonDocument, right: &BsonDocument) -> bool {
    matches!((mongodb::bson::to_vec(left), mongodb::bson::to_vec(right)), (Ok(left), Ok(right)) if left == right)
}
