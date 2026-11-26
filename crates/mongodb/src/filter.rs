use crate::Error;
use datastratum_core::{MONGO_MAX_FILTER_BYTES, MongoEqualityFilter};
use mongodb::bson::{Bson, Document, doc};
use serde::{Deserialize, Serialize};

// Parsing known shapes before BSON conversion rejects duplicate or unknown
// properties. A generic JSON object would silently discard duplicate keys.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Scalar {
    String(String),
    Boolean(bool),
    Null(()),
    Tagged(Tag),
}

#[derive(Serialize, Deserialize)]
enum Tag {
    #[serde(rename = "$numberInt")]
    Int(String),
    #[serde(rename = "$numberLong")]
    Long(String),
    #[serde(rename = "$numberDouble")]
    Double(String),
    #[serde(rename = "$numberDecimal")]
    Decimal(String),
    #[serde(rename = "$oid")]
    ObjectId(String),
    #[serde(rename = "$date")]
    Date(Millis),
    #[serde(rename = "$binary")]
    Binary(Binary),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Millis {
    #[serde(rename = "$numberLong")]
    milliseconds: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binary {
    base64: String,
    #[serde(rename = "subType")]
    subtype: String,
}

pub(super) fn predicate(filter: &MongoEqualityFilter) -> Result<Document, Error> {
    if filter.field.is_empty()
        || filter.field.len() > 255
        || filter.field.contains('\0')
        || filter.value_ejson.len() > MONGO_MAX_FILTER_BYTES
    {
        return Err(Error::Filter);
    }
    let scalar: Scalar = serde_json::from_str(&filter.value_ejson).map_err(|_| Error::Filter)?;
    let syntax = serde_json::to_value(scalar).map_err(|_| Error::Filter)?;
    let value = Bson::try_from(syntax.clone()).map_err(|_| Error::Filter)?;
    let kind = match &value {
        Bson::String(_) => "string",
        Bson::Boolean(_) => "bool",
        Bson::Null => "null",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Double(_) => "double",
        Bson::Decimal128(_) => "decimal",
        Bson::ObjectId(_) => "objectId",
        Bson::DateTime(_) => "date",
        Bson::Binary(_) => "binData",
        _ => return Err(Error::Filter),
    };
    if value.clone().into_canonical_extjson() != syntax {
        return Err(Error::Filter);
    }
    // $getField addresses literal top-level keys, including periods and '$'.
    // Aggregation $type distinguishes the whole field's type from its elements
    // and reports "missing" for an absent key.
    let field = doc! { "$getField": { "field": { "$literal": &filter.field }, "input": "$$ROOT" } };
    Ok(doc! { "$expr": { "$and": [
        { "$eq": [{ "$type": field.clone() }, kind] },
        { "$eq": [field, { "$literal": value }] }
    ] } })
}
