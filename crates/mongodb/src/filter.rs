use crate::Error;
use datastratum_core::{MONGO_MAX_FILTER_BYTES, MongoEqualityFilter, MongoGridComparison};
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

pub(super) fn scalar(text: &str) -> Result<Bson, Error> {
    if text.len() > MONGO_MAX_FILTER_BYTES {
        return Err(Error::Filter);
    }
    let scalar: Scalar = serde_json::from_str(text).map_err(|_| Error::Filter)?;
    let syntax = serde_json::to_value(scalar).map_err(|_| Error::Filter)?;
    let value = Bson::try_from(syntax.clone()).map_err(|_| Error::Filter)?;
    if value.clone().into_canonical_extjson() != syntax {
        return Err(Error::Filter);
    }
    Ok(value)
}

pub(super) fn predicate(filter: &MongoEqualityFilter) -> Result<Document, Error> {
    if filter.field.is_empty() || filter.field.len() > 255 || filter.field.contains('\0') {
        return Err(Error::Filter);
    }
    let value = scalar(&filter.value_ejson)?;
    let kind = comparable_kind(&value)?;
    let field = field(&filter.field);
    Ok(doc! { "$expr": { "$and": [
        { "$eq": [{ "$type": field.clone() }, kind] },
        { "$eq": [field, { "$literal": value }] }
    ] } })
}

fn comparable_kind(value: &Bson) -> Result<&'static str, Error> {
    Ok(match value {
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
    })
}

fn field(name: &str) -> Document {
    // $getField addresses literal top-level keys, including periods and '$'.
    // Aggregation $type distinguishes the whole field's type from its elements
    // and reports "missing" for an absent key.
    doc! { "$getField": { "field": { "$literal": name }, "input": "$$ROOT" } }
}

pub(super) fn grid_predicate(
    filter: &MongoEqualityFilter,
    comparison: &MongoGridComparison,
) -> Result<Document, Error> {
    if filter.field.is_empty() || filter.field.len() > 255 || filter.field.contains('\0') {
        return Err(Error::Filter);
    }
    if matches!(comparison, MongoGridComparison::Identity) {
        if filter.field != "_id" {
            return Err(Error::Filter);
        }
        return crate::grid::identity_predicate(&filter.value_ejson);
    }
    let value = scalar(&filter.value_ejson)?;
    let field = field(&filter.field);
    match comparison {
        MongoGridComparison::Contains if matches!(value, Bson::String(_)) => Ok(doc! {
            "$expr": { "$cond": [
                {"$eq":[{"$type":field.clone()},"string"]},
                {"$gte":[{"$indexOfCP":[field,{"$literal":value}]},0]},
                false
            ]}
        }),
        MongoGridComparison::Between { upper_ejson } => {
            let upper = scalar(upper_ejson)?;
            let kind = comparable_kind(&value)?;
            if kind != comparable_kind(&upper)?
                || !matches!(
                    kind,
                    "int" | "long" | "double" | "decimal" | "string" | "date"
                )
            {
                return Err(Error::Filter);
            }
            Ok(doc! { "$expr": { "$and": [
                {"$eq":[{"$type":field.clone()},kind]},
                {"$gte":[field.clone(),{"$literal":value}]},
                {"$lte":[field,{"$literal":upper}]}
            ]}})
        }
        _ => Err(Error::Filter),
    }
}
