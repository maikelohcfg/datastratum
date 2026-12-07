//! One acknowledged, guarded replacement of an existing top-level BSON Int64.
use crate::{Error, READ_TIME, SERVER_TIME, bounded, document, inspector, valid_collection};
use datastratum_core::{Document, MONGO_MAX_DOCUMENT_BYTES};
use mongodb::{
    Client, Database,
    bson::{
        Bson, Document as BsonDocument, RawBsonRef, RawDocument, RawDocumentBuf, doc, oid::ObjectId,
    },
    error::ErrorKind,
    options::{ClientOptions, Collation, ReadConcern, ReadPreference, SelectionCriteria},
};

const OBSERVATION_BYTES: i32 = 4096;

/// A driver handle whose constructor disables both ordinary retries and the
/// raw-command overload retry. Supports the same native read APIs by reference.
pub struct GuardedDatabase(Database);

impl GuardedDatabase {
    pub fn open(mut options: ClientOptions, database: &str) -> mongodb::error::Result<Self> {
        options.retry_reads = Some(false);
        options.retry_writes = Some(false);
        Ok(Self(Client::with_options(options)?.database(database)))
    }
}

impl std::ops::Deref for GuardedDatabase {
    type Target = Database;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Int64Capture {
    id: ObjectId,
    field: String,
    original: i64,
}

impl Int64Capture {
    /// Read the authoritative BSON returned by the native cursor. A renderer
    /// projection, id string, original value or update expression is never an input.
    pub fn from_document(record: &Document, field: &str) -> Result<Self, Error> {
        if field.is_empty() || field.len() > 255 || field == "_id" || field.starts_with('$') || field.contains('.') ||
           field.chars().any(|c| c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}'))
           || record.bson.len() > MONGO_MAX_DOCUMENT_BYTES {
            return Err(Error::EditUnavailable);
        }
        let raw = RawDocument::from_bytes(&record.bson).map_err(|_| Error::EditUnavailable)?;
        let mut id = None;
        let mut original = None;
        for pair in raw {
            let (name, value) = pair.map_err(|_| Error::EditUnavailable)?;
            if name == "_id" {
                let RawBsonRef::ObjectId(value) = value else {
                    return Err(Error::EditUnavailable);
                };
                if id.replace(value).is_some() {
                    return Err(Error::EditUnavailable);
                }
            } else if name == field {
                let RawBsonRef::Int64(value) = value else {
                    return Err(Error::EditUnavailable);
                };
                if original.replace(value).is_some() {
                    return Err(Error::EditUnavailable);
                }
            }
        }
        Ok(Self {
            id: id.ok_or(Error::EditUnavailable)?,
            field: field.to_owned(),
            original: original.ok_or(Error::EditUnavailable)?,
        })
    }

    pub fn object_id(&self) -> String {
        self.id.to_hex()
    }
    pub fn field(&self) -> &str {
        &self.field
    }
    pub fn original(&self) -> i64 {
        self.original
    }

    fn expression(&self) -> BsonDocument {
        doc! { "$getField": { "field": { "$literal": &self.field }, "input": "$$ROOT" } }
    }

    fn occurrences(&self) -> BsonDocument {
        doc! {"$size":{"$filter":{"input":{"$objectToArray":"$$ROOT"},"as":"entry",
        "cond":{"$eq":["$$entry.k",{"$literal":&self.field}]}}}}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOutcome {
    Applied,
    Conflict,
    Denied { code: i32 },
    Rejected { code: Option<i32> },
    Unknown { code: Option<i32> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObservedField {
    Int64(Int64Capture),
    Other {
        native_type: String,
        display: Option<String>,
    },
    MissingField,
    MissingDocument,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdatePermission {
    Allowed,
    Denied,
    Unknown,
}

fn update_command(collection: &str, capture: &Int64Capture, proposed: i64) -> BsonDocument {
    let field = capture.expression();
    let guard = doc! { "_id":capture.id, "$expr": { "$and": [
        {"$eq":[capture.occurrences(),1]}, {"$eq":[{"$type":field.clone()},"long"]}, {"$eq":[field,{"$literal":capture.original}]}
    ]}};
    // Capture excludes path/operator syntax. Classic $set only touches this
    // existing, fixed-width value and preserves opaque/repeated sibling fields.
    let mut set = BsonDocument::new();
    set.insert(&capture.field, proposed);
    doc! {"update":collection,"ordered":true,"updates":[{"q":guard,"u":{"$set":set},"multi":false,"upsert":false,"collation":{"locale":"simple"}}],
    "writeConcern":{"w":1,"wtimeout":4000},"maxTimeMS":SERVER_TIME.as_millis() as i64}
}

pub(super) fn number(value: Option<&Bson>) -> Option<i64> {
    match value {
        Some(Bson::Int32(n)) => Some((*n).into()),
        Some(Bson::Int64(n)) => Some(*n),
        _ => None,
    }
}

pub(super) fn code(doc: &BsonDocument) -> Option<i32> {
    number(doc.get("code")).and_then(|n| i32::try_from(n).ok())
}

pub(super) fn rejected(code: i32) -> EditOutcome {
    if code == 13 {
        EditOutcome::Denied { code }
    } else {
        EditOutcome::Rejected { code: Some(code) }
    }
}

pub(super) fn receipt(reply: &BsonDocument) -> EditOutcome {
    if let Some(wc) = reply.get("writeConcernError") {
        return EditOutcome::Unknown {
            code: wc.as_document().and_then(code),
        };
    }
    let matched = number(reply.get("n"));
    let changed = number(reply.get("nModified"));
    if let Some(errors) = reply.get("writeErrors") {
        if let Some(errors) = errors.as_array()
            && let [item] = errors.as_slice()
            && let Some(item) = item.as_document()
            && let Some(code) = code(item)
            && number(item.get("index")) == Some(0)
            && matched == Some(0)
            && matches!(changed, Some(0) | None)
        {
            return rejected(code);
        }
        return EditOutcome::Unknown { code: None };
    }
    if reply.get("upserted").is_some() {
        return EditOutcome::Unknown { code: None };
    }
    match (matched, changed) {
        (Some(1), Some(1)) => EditOutcome::Applied,
        (Some(0), Some(0)) => EditOutcome::Conflict,
        _ => EditOutcome::Unknown { code: None },
    }
}

pub(super) fn failed(cause: mongodb::error::Error) -> EditOutcome {
    let before_dispatch = matches!(
        cause.kind.as_ref(),
        ErrorKind::ServerSelection { .. }
            | ErrorKind::Authentication { .. }
            | ErrorKind::InvalidArgument { .. }
            | ErrorKind::InvalidTlsConfig { .. }
    );
    let code = match Error::from(cause) {
        Error::Server(n) => Some(n),
        _ => None,
    };
    // A substantive single-write error or a known command validation/permission
    // error confirms rejection. Interrupted/timeout/network/write-concern
    // errors may arrive after the server applied the update.
    match code {
        Some(n @ (2 | 9 | 13 | 14 | 18 | 20 | 26 | 40 | 52 | 53 | 66 | 72 | 73 | 121 | 11000)) => {
            rejected(n)
        }
        _ if before_dispatch => EditOutcome::Rejected { code },
        _ => EditOutcome::Unknown { code },
    }
}

pub async fn apply_int64(
    db: &GuardedDatabase,
    collection: &str,
    capture: &Int64Capture,
    proposed: i64,
) -> EditOutcome {
    if !valid_collection(collection) || proposed == capture.original {
        return EditOutcome::Rejected { code: None };
    }
    // Generic run_command does not retry ordinary command failures. The
    // application's client also disables read/write and overload retries.
    let command = update_command(collection, capture, proposed);
    match tokio::time::timeout(READ_TIME, async {
        db.run_command(command)
            .selection_criteria(SelectionCriteria::ReadPreference(ReadPreference::Primary))
            .await
    })
    .await
    {
        Ok(Ok(result)) => receipt(&result),
        Ok(Err(cause)) => failed(cause),
        Err(_) => EditOutcome::Unknown { code: None },
    }
}

pub async fn observe_int64(
    db: &Database,
    collection: &str,
    capture: &Int64Capture,
) -> Result<ObservedField, Error> {
    if !valid_collection(collection) {
        return Err(Error::CollectionName);
    }
    let field = capture.expression();
    // Report the type even when a concurrently grown field is too large to
    // display. The database transmits at most one small projected value.
    let projection = doc! { "_id":0,"occurrences":capture.occurrences(),"kind":{"$type":field.clone()},"value":{"$cond":[
    {"$lte":[{"$bsonSize":{"value":field.clone()}},OBSERVATION_BYTES]},field,"$$REMOVE"]}};
    bounded(async {
        // A driver in direct-connection mode can send primaryPreferred to a
        // replica member even when primary is requested. Check role and require
        // a primary-only, linearizable read across a possible stepdown.
        let hello = db.run_command(doc! {"hello":1}).await?;
        if hello.get_bool("isWritablePrimary") != Ok(true) {
            return Err(Error::PrimaryUnavailable);
        }
        let records = db.collection::<RawDocumentBuf>(collection);
        let query = records
            .find_one(doc! {"_id":capture.id})
            .projection(projection)
            .collation(Collation::builder().locale("simple").build())
            .selection_criteria(SelectionCriteria::ReadPreference(ReadPreference::Primary))
            .max_time(SERVER_TIME);
        let query = if hello.contains_key("setName") {
            query.read_concern(ReadConcern::linearizable())
        } else {
            query
        };
        let row = query.await?;
        let Some(row) = row else {
            return Ok(ObservedField::MissingDocument);
        };
        if row.as_bytes().len() > OBSERVATION_BYTES as usize + 128 {
            return Err(Error::InvalidResponse);
        }
        let kind = row.get_str("kind").map_err(|_| Error::InvalidResponse)?;
        if row.get_i32("occurrences") != Ok(i32::from(kind != "missing")) {
            return Err(Error::InvalidResponse);
        }
        match (kind, row.get("value").map_err(|_| Error::InvalidResponse)?) {
            ("missing", None) => Ok(ObservedField::MissingField),
            ("long", Some(RawBsonRef::Int64(current))) => Ok(ObservedField::Int64(Int64Capture {
                original: current,
                ..capture.clone()
            })),
            ("missing" | "long", _) => Err(Error::InvalidResponse),
            (_, Some(value)) => {
                let text = document::projected_value(value, 0)
                    .ok_or(Error::InvalidResponse)?
                    .to_string();
                let display = (text.len() <= OBSERVATION_BYTES as usize).then_some(text);
                Ok(ObservedField::Other {
                    native_type: inspector::native_type(value).into(),
                    display,
                })
            }
            (kind, None) => {
                let kind = match kind {
                    "string" => "String",
                    "object" => "Document",
                    "array" => "Array",
                    "binData" => "Binary",
                    "regex" => "RegularExpression",
                    "javascript" => "JavaScript",
                    "javascriptWithScope" => "JavaScriptWithScope",
                    "symbol" => "Symbol",
                    "dbPointer" => "DBPointer",
                    _ => return Err(Error::InvalidResponse),
                };
                Ok(ObservedField::Other {
                    native_type: kind.into(),
                    display: None,
                })
            }
        }
    })
    .await
}

fn permission(
    reply: &BsonDocument,
    database: &str,
    collection: &str,
    user: &str,
    auth_database: &str,
) -> UpdatePermission {
    use UpdatePermission::*;
    let Ok(info) = reply.get_document("authInfo") else {
        return Unknown;
    };
    let Ok(users) = info.get_array("authenticatedUsers") else {
        return Unknown;
    };
    let [Bson::Document(identity)] = users.as_slice() else {
        return Unknown;
    };
    if identity.get_str("user") != Ok(user) || identity.get_str("db") != Ok(auth_database) {
        return Unknown;
    }
    let Ok(grants) = info.get_array("authenticatedUserPrivileges") else {
        return Unknown;
    };
    if grants.len() > 2048 {
        return Unknown;
    }
    let mut uncertain = false;
    for item in grants {
        let Some(grant) = item.as_document() else {
            return Unknown;
        };
        let (Ok(resource), Ok(actions)) =
            (grant.get_document("resource"), grant.get_array("actions"))
        else {
            return Unknown;
        };
        if actions.len() > 512 || actions.iter().any(|v| v.as_str().is_none()) {
            return Unknown;
        }
        if !actions
            .iter()
            .any(|v| matches!(v.as_str(), Some("update" | "anyAction")))
        {
            continue;
        }
        if resource.get_bool("anyResource") == Ok(true) {
            return Allowed;
        }
        if resource.get_bool("cluster") == Ok(true) {
            continue;
        }
        let (Ok(db), Ok(name)) = (resource.get_str("db"), resource.get_str("collection")) else {
            uncertain = true;
            continue;
        };
        if (!db.is_empty() && db != database) || (!name.is_empty() && name != collection) {
            continue;
        }
        if (db.is_empty() && matches!(database, "local" | "config"))
            || (name.is_empty() && collection.starts_with("system."))
        {
            uncertain = true;
            continue;
        }
        return Allowed;
    }
    if uncertain { Unknown } else { Denied }
}

pub async fn update_permission(
    db: &Database,
    collection: &str,
    user: &str,
    auth_database: &str,
) -> UpdatePermission {
    if !valid_collection(collection) {
        return UpdatePermission::Unknown;
    }
    let result = bounded(async {
        Ok(db
            .client()
            .database("admin")
            .run_command(doc! {"connectionStatus":1,"showPrivileges":true})
            .await?)
    })
    .await;
    result.map_or(UpdatePermission::Unknown, |reply| {
        permission(&reply, db.name(), collection, user, auth_database)
    })
}

/// A planner-only update confirms authorization on this ordinary collection
/// without matching documents or executing the update.
pub async fn anonymous_update_permission(db: &Database, collection: &str) -> UpdatePermission {
    if !valid_collection(collection)
        || collection.starts_with("system.")
        || collection.contains('$')
    {
        return UpdatePermission::Denied;
    }
    let command = doc! {
        "explain": {
            "update": collection,
            "updates": [{
                "q": { "$expr": { "$eq": [1, 0] } },
                "u": { "$set": { "datastratumPermissionCheck": true } },
                "upsert": false,
                "multi": false,
            }],
        },
        "verbosity": "queryPlanner",
        "maxTimeMS": SERVER_TIME.as_millis() as i64,
    };
    let result = bounded(async { Ok(db.run_command(command).await?) }).await;
    match result {
        Ok(reply) => {
            let namespace = format!("{}.{collection}", db.name());
            if reply
                .get_document("queryPlanner")
                .is_ok_and(|planner| planner.get_str("namespace") == Ok(namespace.as_str()))
            {
                UpdatePermission::Allowed
            } else {
                UpdatePermission::Unknown
            }
        }
        Err(Error::Server(13 | 18)) => UpdatePermission::Denied,
        Err(_) => UpdatePermission::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::rawdoc;

    fn source(raw: RawDocumentBuf) -> Document {
        Document {
            bson: raw.into_bytes(),
            canonical_extended_json: r#"{"_id":"fake","counter":2}"#.into(),
        }
    }

    #[test]
    fn only_unambiguous_native_object_id_and_literal_int64_are_eligible() {
        let id = ObjectId::from_bytes([0x7f; 12]);
        let doc = source(
            rawdoc! {"_id":id, "a$b":i64::MIN, "$a":7_i64,"a.b":8_i64,"int":7_i32,"object":{"$numberLong":"7"},"values":[7_i64]},
        );
        let captured = Int64Capture::from_document(&doc, "a$b").unwrap();
        assert_eq!(captured.object_id(), id.to_hex());
        assert_eq!(captured.original(), i64::MIN);
        for field in [
            "int",
            "object",
            "values",
            "missing",
            "_id",
            "",
            "\u{202e}x",
            "$a",
            "a.b",
        ] {
            assert!(Int64Capture::from_document(&doc, field).is_err());
        }
        let mut duplicate = rawdoc! {"_id":id,"x":7_i64};
        duplicate.append("x", 8_i64);
        assert!(Int64Capture::from_document(&source(duplicate), "x").is_err());
        assert!(
            Int64Capture::from_document(
                &source(rawdoc! {"_id":{"$oid":id.to_hex()},"x":7_i64}),
                "x"
            )
            .is_err()
        );
        let cmd = update_command("c", &captured, i64::MAX);
        let write = cmd.get_array("updates").unwrap()[0].as_document().unwrap();
        assert_eq!(write.get_bool("upsert"), Ok(false));
        assert_eq!(write.get_bool("multi"), Ok(false));
        assert_eq!(
            write
                .get_document("u")
                .unwrap()
                .get_document("$set")
                .unwrap(),
            &doc! {"a$b":i64::MAX}
        );
        assert_eq!(
            write.get_document("q").unwrap().get_object_id("_id"),
            Ok(id)
        );
        assert_eq!(
            cmd.get_document("writeConcern").unwrap().get_i32("w"),
            Ok(1)
        );
    }

    #[test]
    fn write_receipts_require_a_consistent_acknowledged_single_outcome() {
        assert_eq!(receipt(&doc! {"n":1,"nModified":1}), EditOutcome::Applied);
        assert_eq!(receipt(&doc! {"n":0,"nModified":0}), EditOutcome::Conflict);
        assert_eq!(
            receipt(&doc! {"n":1,"nModified":1,"writeConcernError":{"code":64}}),
            EditOutcome::Unknown { code: Some(64) }
        );
        assert_eq!(
            receipt(&doc! {"n":0,"nModified":0,"writeErrors":[{"index":0,"code":121}]}),
            EditOutcome::Rejected { code: Some(121) }
        );
        for wire in [
            doc! {},
            doc! {"n":1,"nModified":0},
            doc! {"n":0,"nModified":1},
            doc! {"n":1,"nModified":1,"upserted":[{"_id":7}]},
            doc! {"n":0,"nModified":0,"writeErrors":[{"index":1,"code":13}]},
        ] {
            assert_eq!(receipt(&wire), EditOutcome::Unknown { code: None });
        }
    }

    #[test]
    fn effective_grants_include_wildcards_and_conservative_introspection_fallbacks() {
        let access = |resource: BsonDocument, action: &str, database: &str, name: &str| {
            let reply = doc! {"authInfo":{"authenticatedUsers":[{"user":"u","db":"admin"}],"authenticatedUserPrivileges":[{"resource":resource,"actions":[action]}]}};
            permission(&reply, database, name, "u", "admin")
        };
        for grant in [
            doc! {"db":"main","collection":"events"},
            doc! {"db":"main","collection":""},
            doc! {"db":"","collection":"events"},
            doc! {"anyResource":true},
        ] {
            assert_eq!(
                access(grant, "update", "main", "events"),
                UpdatePermission::Allowed
            );
        }
        assert_eq!(
            access(
                doc! {"db":"","collection":""},
                "anyAction",
                "main",
                "events"
            ),
            UpdatePermission::Allowed
        );
        assert_eq!(
            access(
                doc! {"db":"","collection":""},
                "update",
                "main",
                "system.profile"
            ),
            UpdatePermission::Unknown
        );
        assert_eq!(
            access(
                doc! {"db":"main","collection":"other"},
                "update",
                "main",
                "events"
            ),
            UpdatePermission::Denied
        );
        assert_eq!(
            access(
                doc! {"db":"main","collection":"events"},
                "find",
                "main",
                "events"
            ),
            UpdatePermission::Denied
        );
        assert_eq!(
            access(doc! {"newResource":"any"}, "update", "main", "events"),
            UpdatePermission::Unknown
        );
        assert_eq!(
            permission(&doc! {}, "main", "events", "u", "admin"),
            UpdatePermission::Unknown
        );
    }
}
