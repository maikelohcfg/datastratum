use bytes::BytesMut;
use std::{error::Error, fmt};
use tokio_postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};

/// PostgreSQL receives the UTF-8 input for the type inferred by Parse/Describe.
/// Bind sends the value separately from the prepared SQL.
pub struct EditorParameter<'a>(Option<&'a str>);

impl<'a> EditorParameter<'a> {
    pub fn new(value: Option<&'a str>) -> Self {
        Self(value)
    }
}

impl fmt::Debug for EditorParameter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EditorParameter([redacted])")
    }
}

impl ToSql for EditorParameter<'_> {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let Some(text) = self.0 else {
            return Ok(IsNull::Yes);
        };
        if text.as_bytes().contains(&0) {
            return Err("PostgreSQL text parameters cannot contain a zero byte".into());
        }
        out.extend_from_slice(text.as_bytes());
        Ok(IsNull::No)
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_input_receives_exact_bytes_or_an_explicit_null() {
        let mut bytes = BytesMut::new();
        let amount = EditorParameter::new(Some("9007199254740993.0010"));
        assert!(matches!(amount.encode_format(&Type::NUMERIC), Format::Text));
        assert!(matches!(
            amount.to_sql_checked(&Type::NUMERIC, &mut bytes).unwrap(),
            IsNull::No
        ));
        assert_eq!(bytes.as_ref(), b"9007199254740993.0010");
        assert_eq!(format!("{amount:?}"), "EditorParameter([redacted])");
        bytes.clear();
        for (value, null) in [(Some(""), false), (None, true)] {
            let encoded = EditorParameter::new(value)
                .to_sql_checked(&Type::TEXT, &mut bytes)
                .unwrap();
            assert_eq!(matches!(encoded, IsNull::Yes), null);
            assert!(bytes.is_empty());
        }
        assert!(
            EditorParameter::new(Some("a\0b"))
                .to_sql_checked(&Type::TEXT, &mut bytes)
                .is_err()
        );
        assert!(bytes.is_empty());
    }
}
