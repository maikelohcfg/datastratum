use datastratum_core::{Document, MONGO_MAX_DOCUMENT_BYTES, MONGO_MAX_PAGE_BYTES, MongoPageEnd};
use mongodb::bson::{Bson, RawBsonRef, RawDocument};
use serde_json::{Map, Value, json};
use std::io::{self, Write};

use crate::{Error, pages::Record};

/// Count the real compact wire representation, including escaped projection
/// text and the decimal digits and commas used to encode each original byte.
struct ByteCount(usize);

impl Write for ByteCount {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn encoded_size(value: &impl serde::Serialize) -> Result<usize, Error> {
    let mut size = ByteCount(0);
    serde_json::to_writer(&mut size, value).map_err(|_| Error::InvalidResponse)?;
    Ok(size.0)
}

pub(super) fn project(raw: &RawDocument) -> Result<Record<Document>, Error> {
    if raw.as_bytes().len() > MONGO_MAX_DOCUMENT_BYTES {
        return Ok(Record::Stop(MongoPageEnd::DocumentTooLarge));
    }
    let Some(projection) = object(raw, 0) else {
        return Ok(Record::Stop(MongoPageEnd::Unrepresentable));
    };
    // Some specialized system collections omit _id. A forward browse sorted
    // by _id cannot offer a stable position for a record without that key.
    if !projection.contains_key("_id") {
        return Ok(Record::Stop(MongoPageEnd::Unrepresentable));
    }
    let document = Document {
        bson: raw.as_bytes().to_vec(),
        canonical_extended_json: Value::Object(projection).to_string(),
    };
    let size = encoded_size(&document)?;
    if size + 2 > MONGO_MAX_PAGE_BYTES {
        return Ok(Record::Stop(MongoPageEnd::DocumentTooLarge));
    }
    Ok(Record::Value(document, size))
}

// Traverse named BSON entries directly. Deserializing a document through
// Extended JSON can reinterpret literal marker-shaped objects, and collecting
// into a map without checking would silently overwrite duplicate keys.
fn object(raw: &RawDocument, depth: usize) -> Option<Map<String, Value>> {
    if depth > 100 {
        return None;
    }
    let mut fields = Map::new();
    for item in raw {
        let (key, value) = item.ok()?;
        if fields.contains_key(key) {
            return None;
        }
        fields.insert(key.to_owned(), projected_value(value, depth)?);
    }
    Some(fields)
}

pub(super) fn projected_value(value: RawBsonRef<'_>, depth: usize) -> Option<Value> {
    match value {
        RawBsonRef::Document(doc) => Some(Value::Object(object(doc, depth + 1)?)),
        RawBsonRef::Array(array) => {
            if depth >= 100 {
                return None;
            }
            let doc = RawDocument::from_bytes(array.as_bytes()).ok()?;
            let mut values = Vec::new();
            for (index, item) in doc.into_iter().enumerate() {
                let (key, value) = item.ok()?;
                if key != index.to_string() {
                    return None;
                }
                values.push(projected_value(value, depth + 1)?);
            }
            Some(Value::Array(values))
        }
        RawBsonRef::JavaScriptCodeWithScope(code) => Some(json!({
            "$code": code.code, "$scope": object(code.scope, depth + 1)?
        })),
        scalar => Some(Bson::try_from(scalar).ok()?.into_canonical_extjson()),
    }
}
