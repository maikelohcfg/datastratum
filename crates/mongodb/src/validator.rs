use crate::{Error, READ_TIME, SERVER_TIME, bounded, edit};
use mongodb::{
    Database,
    bson::{Binary, Bson, Document, RawDocumentBuf, doc, spec::BinarySubtype},
    options::{ReadPreference, SelectionCriteria},
};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};

const MAX_VALIDATOR: usize = 16 * 1024;

#[derive(Clone, PartialEq)]
pub struct Capture {
    uuid: Binary,
    validator: RawDocumentBuf,
    level: String,
    action: String,
}

impl Capture {
    pub fn text(&self) -> Result<String, Error> {
        let original =
            Document::try_from(self.validator.as_ref()).map_err(|_| Error::InvalidResponse)?;
        Ok(Bson::Document(original)
            .into_canonical_extjson()
            .to_string())
    }

    pub fn level(&self) -> &str {
        &self.level
    }
    pub fn action(&self) -> &str {
        &self.action
    }
    pub fn editable(&self) -> bool {
        self.text().ok().is_some_and(|text| proposed(&text).is_ok())
    }
}

struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Json;
        impl<'de> Visitor<'de> for Json {
            type Value = Unique;

            fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                out.write_str("JSON with unique field names")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Unique, E> {
                Ok(Unique(Value::Bool(value)))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Unique, E> {
                Ok(Unique(value.into()))
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Unique, E> {
                Ok(Unique(value.into()))
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Unique, E> {
                Ok(Unique(value.into()))
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Unique, E> {
                Ok(Unique(value.into()))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }

            fn visit_seq<S: SeqAccess<'de>>(self, mut items: S) -> Result<Unique, S::Error> {
                let mut values = Vec::new();
                while let Some(Unique(value)) = items.next_element()? {
                    values.push(value);
                }
                Ok(Unique(Value::Array(values)))
            }

            fn visit_map<M: MapAccess<'de>>(self, mut entries: M) -> Result<Unique, M::Error> {
                let mut fields = Map::new();
                while let Some((name, Unique(value))) = entries.next_entry::<String, Unique>()? {
                    if name.contains('\0') || fields.insert(name, value).is_some() {
                        return Err(de::Error::custom("Invalid or repeated JSON field"));
                    }
                }
                Ok(Unique(Value::Object(fields)))
            }
        }
        input.deserialize_any(Json)
    }
}

pub struct Proposal(Document);

impl Proposal {
    pub fn text(&self) -> String {
        Bson::Document(self.0.clone())
            .into_canonical_extjson()
            .to_string()
    }
}

pub fn proposed(input: &str) -> Result<Proposal, Error> {
    if input.is_empty() || input.len() > MAX_VALIDATOR {
        return Err(Error::Validator);
    }
    let Unique(value) = serde_json::from_str(input).map_err(|_| Error::Validator)?;
    let Bson::Document(rule) = Bson::try_from(value).map_err(|_| Error::Validator)? else {
        return Err(Error::Validator);
    };
    if !rule.is_empty() && (rule.len() != 1 || rule.get_document("$jsonSchema").is_err()) {
        return Err(Error::Validator);
    }
    Ok(Proposal(rule))
}

pub async fn read(db: &Database, name: &str) -> Result<Capture, Error> {
    if !crate::valid_collection(name) || name.starts_with("system.") {
        return Err(Error::CollectionName);
    }
    bounded(async {
        let command = doc! {"listCollections":1,"nameOnly":false,"filter":{"name":name,"type":"collection"},
            "cursor":{"batchSize":1},"maxTimeMS":SERVER_TIME.as_millis() as i64};
        let mut cursor = db.run_cursor_command(command).await?.with_type::<RawDocumentBuf>();
        if !cursor.advance().await? || crate::collection_name(cursor.current())? != name {
            return Err(Error::Unavailable);
        }
        let raw = cursor.current();
        let uuid = raw.get_document("info").and_then(|info| info.get_binary("uuid"))
            .map_err(|_| Error::InvalidResponse)?;
        if uuid.subtype != BinarySubtype::Uuid || uuid.bytes.len() != 16 {
            return Err(Error::InvalidResponse);
        }
        let options = raw.get_document("options").map_err(|_| Error::InvalidResponse)?;
        let validator = match options.get_document("validator") {
            Ok(value) if value.as_bytes().len() <= MAX_VALIDATOR => RawDocumentBuf::from_bytes(value.as_bytes().to_vec()).map_err(|_| Error::InvalidResponse)?,
            Ok(_) => return Err(Error::Validator),
            Err(_) => RawDocumentBuf::new(),
        };
        Ok(Capture {
            uuid: Binary { subtype: uuid.subtype, bytes: uuid.bytes.to_vec() },
            validator,
            level: options.get_str("validationLevel").unwrap_or("strict").to_owned(),
            action: options.get_str("validationAction").unwrap_or("error").to_owned(),
        })
    }).await
}

pub async fn preview(db: &Database, name: &str, rule: &Proposal) -> Result<bool, Error> {
    if rule.0.is_empty() {
        return Ok(false);
    }
    bounded(async {
        let pipeline = [
            doc! {"$match":{"$nor":[rule.0.clone()]}},
            doc! {"$limit":1},
            doc! {"$project":{"_id":0,"found":{"$literal":true}}},
        ];
        let mut cursor = db
            .collection::<Document>(name)
            .aggregate(pipeline)
            .max_time(SERVER_TIME)
            .allow_disk_use(false)
            .batch_size(1)
            .await?;
        Ok(cursor.advance().await?)
    })
    .await
}

pub async fn apply(
    db: &edit::GuardedDatabase,
    name: &str,
    expected: &Capture,
    rule: &Proposal,
    before_dispatch: impl AsyncFnOnce() -> bool,
) -> edit::EditOutcome {
    use edit::EditOutcome::*;
    match read(db, name).await {
        Ok(current) if current == *expected => (),
        Ok(_) | Err(Error::Unavailable) => return Conflict,
        Err(Error::Server(code @ (13 | 18))) => return Denied { code },
        Err(Error::Server(code)) => return Rejected { code: Some(code) },
        Err(_) => return Rejected { code: None },
    }
    if !before_dispatch().await {
        return Rejected { code: None };
    }
    let command = doc! {"collMod":name,"collectionUUID":expected.uuid.clone(),"validator":rule.0.clone(),
    "writeConcern":{"w":1,"wtimeout":4000},"maxTimeMS":SERVER_TIME.as_millis() as i64};
    let result = tokio::time::timeout(
        READ_TIME,
        db.run_command(command)
            .selection_criteria(SelectionCriteria::ReadPreference(ReadPreference::Primary)),
    )
    .await;
    match result {
        Ok(Ok(reply)) if reply.contains_key("writeConcernError") => Unknown {
            code: reply
                .get_document("writeConcernError")
                .ok()
                .and_then(edit::code),
        },
        Ok(Ok(_)) => Applied,
        Ok(Err(error)) => match Error::from(error.clone()) {
            Error::Server(26 | 361) => Conflict,
            _ => edit::failed(error),
        },
        Err(_) => Unknown { code: None },
    }
}

pub async fn verify(
    db: &Database,
    name: &str,
    expected: &Capture,
    proposed: &Proposal,
) -> Result<String, Error> {
    let hello = bounded(async { Ok(db.run_command(doc! {"hello":1}).await?) }).await?;
    if hello.get_bool("isWritablePrimary") != Ok(true) {
        return Err(Error::PrimaryUnavailable);
    }
    let current = read(db, name).await?;
    if current.uuid != expected.uuid {
        return Ok("The native collection identity changed.".into());
    }
    if current == *expected {
        return Ok("The original validator is present.".into());
    }
    let confirmed = current.level == expected.level
        && current.action == expected.action
        && current.text()? == proposed.text();
    Ok(if confirmed {
        "The proposed validator is present."
    } else {
        "A different validator or validation mode is present."
    }
    .into())
}
