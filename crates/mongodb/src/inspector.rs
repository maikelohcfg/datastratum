//! Present only a retained native document. The BSON element tag supplies its
//! type even when an ordinary embedded object resembles an Extended JSON tag.
use crate::Error;
use datastratum_core::{
    Document, MONGO_MAX_DOCUMENT_BYTES, MongoDocumentSummary, MongoField, MongoGridCell,
};
use mongodb::bson::{Bson, RawBsonRef, RawDocument};

fn raw(document: &Document) -> Result<&RawDocument, Error> {
    if document.bson.len() > MONGO_MAX_DOCUMENT_BYTES {
        return Err(Error::InvalidResponse);
    }
    RawDocument::from_bytes(&document.bson).map_err(|_| Error::InvalidResponse)
}

fn short(text: &str, chars: usize) -> String {
    let mut letters = text.chars();
    let mut preview: String = letters.by_ref().take(chars).collect();
    if letters.next().is_some() {
        preview.push('…');
    }
    preview
}

fn brief(value: RawBsonRef<'_>) -> Result<String, Error> {
    match value {
        RawBsonRef::String(s) => Ok(serde_json::Value::String(short(s, 96)).to_string()),
        RawBsonRef::ObjectId(id) => Ok(id.to_hex()),
        RawBsonRef::Int32(n) => Ok(n.to_string()),
        RawBsonRef::Int64(n) => Ok(n.to_string()),
        RawBsonRef::Decimal128(n) => Ok(n.to_string()),
        RawBsonRef::Double(n) => {
            let v = Bson::Double(n).into_canonical_extjson();
            Ok(v["$numberDouble"]
                .as_str()
                .ok_or(Error::InvalidResponse)?
                .to_owned())
        }
        RawBsonRef::DateTime(date) => Ok(date.timestamp_millis().to_string()),
        RawBsonRef::Binary(binary) if binary.bytes.len() > 64 => {
            Ok(format!("Binary ({} bytes)", binary.bytes.len()))
        }
        RawBsonRef::Document(doc) if doc.as_bytes().len() > 512 => Ok("{…}".into()),
        RawBsonRef::Array(array) if array.as_bytes().len() > 512 => Ok("[…]".into()),
        value => Ok(short(
            &Bson::try_from(value)
                .map_err(|_| Error::InvalidResponse)?
                .into_canonical_extjson()
                .to_string(),
            96,
        )),
    }
}

/// Compact list values. Exact values and field types are available on inspection.
pub fn summary(document: &Document) -> Result<MongoDocumentSummary, Error> {
    let doc = raw(document)?;
    let id = doc
        .get("_id")
        .map_err(|_| Error::InvalidResponse)?
        .ok_or(Error::InvalidResponse)?;
    let mut parts = Vec::with_capacity(2);
    let mut cells = Vec::with_capacity(8);
    for field in doc.into_iter().take(13) {
        let (name, value) = field.map_err(|_| Error::InvalidResponse)?;
        if name != "_id" {
            let display = brief(value)?;
            if parts.len() < 2 {
                parts.push(format!("{} {}", short(name, 40), short(&display, 80)));
            }
            if name.len() <= 255 {
                let editable_ejson = if crate::grid::editable_field(name) {
                    scalar_ejson(value).filter(|v| v.len() <= 1024)
                } else {
                    None
                };
                cells.push(MongoGridCell {
                    field: name.to_owned(),
                    native_type: native_type(value).to_owned(),
                    display,
                    editable_ejson,
                });
            }
        }
    }
    Ok(MongoDocumentSummary {
        id: short(&brief(id)?, 96),
        preview: parts.join(" · "),
        identity: scalar_ejson(id)
            .filter(|v| v.len() <= 4096)
            .or_else(|| crate::grid::encoded_identity(id)),
        cells,
    })
}

fn scalar_ejson(value: RawBsonRef<'_>) -> Option<String> {
    let text = Bson::try_from(value)
        .ok()?
        .into_canonical_extjson()
        .to_string();
    crate::filter::scalar(&text).ok().map(|_| text)
}

pub(super) fn native_type(value: RawBsonRef<'_>) -> &'static str {
    use RawBsonRef::*;
    match value {
        Array(_) => "Array",
        Binary(_) => "Binary",
        Boolean(_) => "Boolean",
        DateTime(_) => "Date",
        DbPointer(_) => "DBPointer",
        Decimal128(_) => "Decimal128",
        Document(_) => "Document",
        Double(_) => "Double",
        Int32(_) => "Int32",
        Int64(_) => "Int64",
        JavaScriptCode(_) => "JavaScript",
        JavaScriptCodeWithScope(_) => "JavaScriptWithScope",
        MaxKey => "MaxKey",
        MinKey => "MinKey",
        Null => "Null",
        ObjectId(_) => "ObjectId",
        RegularExpression(_) => "RegularExpression",
        String(_) => "String",
        Symbol(_) => "Symbol",
        Timestamp(_) => "Timestamp",
        Undefined => "Undefined",
    }
}

/// Native BSON order with at most 100 descriptors per response. Names remain
/// attached to types even when a JSON reader reorders integer-like properties.
pub fn fields(document: &Document, offset: u32) -> Result<(u32, Vec<MongoField>), Error> {
    let mut fields = Vec::new();
    let mut total = 0u32;
    for field in raw(document)? {
        let (name, value) = field.map_err(|_| Error::InvalidResponse)?;
        if total >= offset && fields.len() < 100 {
            fields.push(MongoField {
                name: name.to_owned(),
                native_type: native_type(value).to_owned(),
            });
        }
        total += 1;
    }
    if offset > total {
        return Err(Error::InvalidResponse);
    }
    Ok((total, fields))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::{oid::ObjectId, rawdoc};

    #[test]
    fn raw_types_and_order_drive_summary_and_bounded_fields() {
        let mut doc = rawdoc! { "_id": ObjectId::from_bytes([1;12]), "20": { "$numberLong": "7" }, "10": 7_i64 };
        for i in 0..100 {
            doc.append(format!("more{i}"), "x");
        }
        let source = Document {
            bson: doc.into_bytes(),
            canonical_extended_json: String::new(),
        };
        assert_eq!(summary(&source).unwrap().id, "01".repeat(12));
        let (count, first) = fields(&source, 0).unwrap();
        assert_eq!(count, 103);
        assert_eq!(first.len(), 100);
        assert_eq!(
            (&*first[1].name, &*first[1].native_type),
            ("20", "Document")
        );
        assert_eq!((&*first[2].name, &*first[2].native_type), ("10", "Int64"));
        assert_eq!(fields(&source, 100).unwrap().1.len(), 3);
        assert!(fields(&source, 104).is_err());
    }
}
