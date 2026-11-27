use super::*;
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use std::collections::HashMap;

struct Object(Vec<(String, Cell)>);
impl<'de> Deserialize<'de> for Object {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Object;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a flat row object")
            }
            fn visit_map<M: MapAccess<'de>>(
                self,
                mut map: M,
            ) -> std::result::Result<Object, M::Error> {
                let mut fields = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    if fields.len() >= MAX_COLUMNS
                        || key.len() > 1024
                        || key.is_empty()
                        || fields.iter().any(|(name, _)| name == &key)
                    {
                        return Err(de::Error::custom("Invalid or duplicate JSON field name."));
                    }
                    let raw = map.next_value::<&RawValue>()?.get();
                    let cell = if raw == "null" {
                        Cell::Null
                    } else if raw.starts_with('"') {
                        if raw.len() > 6 * MAX_FIELD_BYTES + 2 {
                            return Err(de::Error::custom("JSON field exceeds the byte limit."));
                        }
                        let s: String = serde_json::from_str(raw).map_err(de::Error::custom)?;
                        if s.len() > MAX_FIELD_BYTES {
                            return Err(de::Error::custom("JSON field exceeds 64 KiB."));
                        }
                        Cell::Text(s)
                    } else {
                        Cell::Unsupported
                    };
                    fields.push((key, cell));
                }
                Ok(Object(fields))
            }
        }
        d.deserialize_map(Fields)
    }
}
struct Rows<'a> {
    problem: &'a mut Option<Problem>,
}
impl Rows<'_> {
    fn fail<E: de::Error>(&mut self, p: Problem) -> E {
        *self.problem = Some(p);
        E::custom("Invalid import row.")
    }
}
impl<'de> Visitor<'de> for Rows<'_> {
    type Value = Input;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an array of row objects")
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> std::result::Result<Input, A::Error> {
        let mut data: Option<Input> = None;
        loop {
            let index = data.as_ref().map_or(1, |t| t.row_count() + 1);
            let Some(Object(fields)) = seq.next_element().map_err(|e| {
                // serde can include source fragments in type diagnostics. Only
                // our known parser messages may cross the native boundary.
                let cause = e.to_string();
                let message = [
                    "Invalid or duplicate JSON field name.",
                    "JSON field exceeds the byte limit.",
                    "JSON field exceeds 64 KiB.",
                ]
                .into_iter()
                .find(|m| cause.starts_with(m))
                .unwrap_or("Expected a valid JSON row object.");
                self.fail(Problem::new(message).at(index, None))
            })?
            else {
                break;
            };
            if data.is_none() {
                let fields = fields
                    .iter()
                    .map(|(n, _)| SourceField {
                        name: n.clone(),
                        native_type: "JSON value".into(),
                    })
                    .collect();
                data = Some(
                    Input::new(ExportFormat::Json, fields)
                        .map_err(|p| self.fail(p.at(index, None)))?,
                );
            }
            let t = data.as_mut().expect("first object established the schema");
            let mut object = fields.into_iter().collect::<HashMap<_, _>>();
            let mut values = Vec::with_capacity(t.fields.len());
            for field in &t.fields {
                values.push(object.remove(&field.name).ok_or_else(|| {
                    self.fail(
                        Problem::new("Every JSON row must supply the same fields.")
                            .at(index, Some(&field.name)),
                    )
                })?);
            }
            if !object.is_empty() {
                return Err(
                    self.fail(Problem::new("This JSON row contains extra fields.").at(index, None))
                );
            }
            t.push(values).map_err(|p| self.fail(p))?;
        }
        data.ok_or_else(|| self.fail(Problem::new("JSON has no row objects.")))
    }
}

// Bound serde's scratch allocation for escaped object keys and strings before
// decoding them. Each UTF-8 byte can occupy at most six ASCII escape bytes.
fn bound_strings(bytes: &[u8]) -> Result<()> {
    let mut pos = 0;
    while pos < bytes.len() {
        if bytes[pos] != b'"' {
            pos += 1;
            continue;
        }
        pos += 1;
        let start = pos;
        while pos < bytes.len() && bytes[pos] != b'"' {
            if bytes[pos] == b'\\' {
                pos += 1;
            }
            pos += 1;
            if pos - start > 6 * MAX_FIELD_BYTES {
                return Err(Problem::new("A JSON field exceeds the byte limit."));
            }
        }
        let raw_size = pos - start;
        pos += 1;
        let mut next = pos;
        while bytes.get(next).is_some_and(u8::is_ascii_whitespace) {
            next += 1;
        }
        if bytes.get(next) == Some(&b':') && raw_size > 6 * 1024 {
            return Err(Problem::new("A JSON field name exceeds 1,024 bytes."));
        }
    }
    Ok(())
}
pub(super) fn decode(bytes: &[u8]) -> Result<Input> {
    bound_strings(bytes)?;
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let report = |e: serde_json::Error| {
        Problem::new(&format!(
            "Invalid JSON row data at line {}, column {}.",
            e.line(),
            e.column()
        ))
    };
    let mut problem = None;
    let data = decoder
        .deserialize_seq(Rows {
            problem: &mut problem,
        })
        .map_err(|e| problem.unwrap_or_else(|| report(e)))?;
    decoder.end().map_err(report)?;
    Ok(data)
}
