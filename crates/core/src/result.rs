use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    pub name: String,
    pub native_type: String,
}

/// Numeric and temporal lexemes cross the WebView boundary without JS coercion.
/// The column descriptor carries the originating engine type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Value {
    Null,
    Bool(bool),
    Int64(String),
    #[serde(rename = "uint64")]
    UInt64(String),
    Decimal(String),
    Float(String),
    Text(String),
    Bytes(Vec<u8>),
    Temporal(String),
    Uuid(String),
    Json(String),
    NativeText(String),
    NativeBinary(Vec<u8>),
}

pub type Row = Vec<Value>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ResultPage {
    pub rows: Vec<Row>,
    /// Size of the compact JSON rows array, including delimiters.
    pub encoded_bytes: usize,
}

/// Original BSON is authoritative, including literal fields that resemble
/// Extended JSON type markers. The projection is for the document editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub bson: Vec<u8>,
    pub canonical_extended_json: String,
}

/// PTTL distinguishes a missing key from a persistent one. Durations are
/// decimal strings because a millisecond count can exceed JS safe integers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", content = "milliseconds", rename_all = "snake_case")]
pub enum KeyExpiry {
    Missing,
    Persistent,
    ExpiresIn(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyMetadata {
    pub key: Vec<u8>,
    pub native_type: String,
    pub expiry: KeyExpiry,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value as Json, json};

    #[test]
    fn wire_keeps_native_values_distinct() {
        let row = vec![
            Value::Int64("9223372036854775807".into()),
            Value::UInt64("18446744073709551615".into()),
            Value::Decimal("-12345678901234567890.00001000".into()),
            Value::Float("NaN".into()),
            Value::Temporal("2026-11-25 10:00:00.000010-05".into()),
            Value::Json(r#"{"n":9007199254740993}"#.into()),
            Value::Bytes(vec![0, 255]),
            Value::Null,
            Value::Text(String::new()),
        ];
        let encoded = serde_json::to_value(&row).unwrap();
        assert_eq!(encoded[1]["kind"], "uint64");
        assert_eq!(
            encoded[0],
            json!({"kind":"int64","value":"9223372036854775807"})
        );
        assert_eq!(encoded[2]["value"], "-12345678901234567890.00001000");
        assert_eq!(encoded[6]["value"], json!([0, 255]));
        assert_eq!(serde_json::from_value::<Row>(encoded).unwrap(), row);
        assert!(serde_json::from_value::<Value>(json!({"kind":"int64","value":123})).is_err());
        assert_eq!(
            serde_json::to_value(Value::Null).unwrap().get("value"),
            None::<&Json>
        );
    }
}
