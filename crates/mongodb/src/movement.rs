//! Guarded MongoDB collection movement. BSON documents never cross the desktop bridge.
use crate::{
    Error, READ_TIME, SERVER_TIME, bounded, collection_name,
    edit::{self, EditOutcome, GuardedDatabase},
    valid_collection,
};
use datastratum_core::{
    DiagramObjectRef, DiagramPage, MovementObjects, MovementRowDisposition, MovementWriteMode,
};
use mongodb::{
    Cursor, Database,
    bson::{
        Binary, Bson, Document, RawArrayBuf, RawDocument, RawDocumentBuf, doc, rawdoc,
        spec::BinarySubtype,
    },
    options::{ReadPreference, SelectionCriteria},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, future::Future, ops::Deref, time::Duration};

mod ai_catalog;

const METADATA_BYTES: usize = 64 * 1024;
// Movement keeps a BSON document and its separately encoded _id together. The
// document is inserted and read back as one native record.
const RECORD_BYTES: usize = 2 * 1024 * 1024;
const INDEX_LIMIT: usize = 64;
const WRITE_CONCERN_TIME: i32 = 4000;

enum Readback {
    Present,
    Exact,
    Fields,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collection {
    name: String,
    uuid: Binary,
    options: Vec<u8>,
}

impl Collection {
    pub fn id(&self) -> &[u8] {
        &self.uuid.bytes
    }

    pub fn options(&self) -> &[u8] {
        &self.options
    }
}

pub struct Record {
    pub id: Vec<u8>,
    pub body: Vec<u8>,
}

/// BSON retains ordered index keys, exact numeric types and validators.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Definition {
    options: Vec<u8>,
    indexes: Vec<Vec<u8>>,
}

pub struct Session {
    db: Database,
}

pub struct Independent(Session);

impl Independent {
    pub fn new(database: GuardedDatabase) -> Self {
        Self(Session::new(&database))
    }

    pub async fn catalog_authority(&self) -> Result<crate::CatalogAuthority, Error> {
        crate::catalog_authority(&self.0.db).await
    }

    pub async fn close(self) -> Result<(), Error> {
        tokio::time::timeout(
            Duration::from_secs(3),
            self.0.db.client().clone().shutdown().immediate(true),
        )
        .await
        .map_err(|_| Error::TimedOut)
    }
}

impl Deref for Independent {
    type Target = Session;

    fn deref(&self) -> &Session {
        &self.0
    }
}

fn primary() -> SelectionCriteria {
    SelectionCriteria::ReadPreference(ReadPreference::Primary)
}

fn user_collection(name: &str) -> Result<(), Error> {
    if valid_collection(name) && !name.starts_with("system.") && !name.contains('$') {
        Ok(())
    } else {
        Err(Error::CollectionName)
    }
}

fn exact_document(bytes: &[u8]) -> Result<Document, Error> {
    let raw = RawDocument::from_bytes(bytes).map_err(|_| Error::MovementDocument)?;
    let doc = Document::try_from(raw).map_err(|_| Error::MovementDocument)?;
    if encoded(&doc)?.as_slice() == bytes {
        Ok(doc)
    } else {
        Err(Error::MovementDocument)
    }
}

fn encoded(doc: &Document) -> Result<Vec<u8>, Error> {
    mongodb::bson::to_vec(doc).map_err(|_| Error::MovementDocument)
}

fn record_identity(body: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    if body.len() > limit {
        return Err(Error::MovementLimit);
    }
    let raw = RawDocument::from_bytes(body).map_err(|_| Error::MovementDocument)?;
    let mut id = None;
    for field in raw {
        let (name, value) = field.map_err(|_| Error::MovementDocument)?;
        if name == "_id" {
            if id.is_some() {
                return Err(Error::MovementDocument);
            }
            let mut identity = RawDocumentBuf::new();
            identity.append_ref("_id", value);
            id = Some(identity.into_bytes());
        }
    }
    let id = id.ok_or(Error::MovementDocument)?;
    if body
        .len()
        .checked_add(id.len())
        .is_none_or(|size| size > limit)
    {
        return Err(Error::MovementLimit);
    }
    Ok(id)
}

pub struct Reader {
    cursor: Cursor<RawDocumentBuf>,
}

impl Reader {
    pub async fn next(&mut self, limit: usize) -> Result<Option<Record>, Error> {
        bounded(async {
            if self.cursor.advance().await? {
                let body = self.cursor.current().as_bytes();
                let id = record_identity(body, limit.min(RECORD_BYTES))?;
                Ok(Some(Record {
                    id,
                    body: body.to_vec(),
                }))
            } else {
                Ok(None)
            }
        })
        .await
    }
}

impl Session {
    pub fn new(database: &GuardedDatabase) -> Self {
        Self {
            db: database.deref().clone(),
        }
    }

    pub async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, Error> {
        let after = after.map(|after| DiagramObjectRef::new("", after.name));
        let page = crate::diagram::live_diagram(
            &self.db,
            &DiagramPage {
                after,
                names_only: Some(true),
                ..Default::default()
            },
        )
        .await?;
        let namespace = self.db.name();
        let qualify = |name| DiagramObjectRef::new(namespace, name);
        Ok(MovementObjects {
            objects: page
                .objects
                .into_iter()
                .filter(|object| user_collection(&object.name).is_ok())
                .map(|object| qualify(object.name))
                .collect(),
            next_after: page.next_after.map(|object| qualify(object.name)),
        })
    }

    pub async fn inspect(&self, name: &str) -> Result<Option<Collection>, Error> {
        user_collection(name)?;
        bounded(async {
            // Full collection metadata supplies the immutable native UUID.
            let command = doc! {"listCollections":1,"filter":{"name":name},"cursor":{"batchSize":1},
            "maxTimeMS":SERVER_TIME.as_millis() as i64};
            let mut cursor = self
                .db
                .run_cursor_command(command)
                .selection_criteria(primary())
                .await?
                .with_type::<RawDocumentBuf>();
            if !cursor.advance().await? {
                return Ok(None);
            }
            let raw = cursor.current();
            if collection_name(raw)? != name {
                return Err(Error::InvalidResponse);
            }
            let id = raw
                .get_document("info")
                .and_then(|info| info.get_binary("uuid"))
                .map_err(|_| Error::InvalidResponse)?;
            if id.subtype != BinarySubtype::Uuid || id.bytes.len() != 16 {
                return Err(Error::InvalidResponse);
            }
            let options = raw
                .get_document("options")
                .map_err(|_| Error::InvalidResponse)?;
            if options.as_bytes().len() > METADATA_BYTES {
                return Err(Error::MovementLimit);
            }
            let uuid = Binary {
                subtype: id.subtype,
                bytes: id.bytes.to_vec(),
            };
            Ok(Some(Collection {
                name: name.to_owned(),
                uuid,
                options: options.as_bytes().to_vec(),
            }))
        })
        .await
    }

    pub async fn reader(&self, collection: &Collection) -> Result<Reader, Error> {
        bounded(async {
            if self.inspect(&collection.name).await?.as_ref() != Some(collection) {
                return Err(Error::Unavailable);
            }
            let hello = self.db.run_command(doc! {"hello":1}).selection_criteria(primary()).await?;
            let mut command = doc! {"find":&collection.name,"collectionUUID":collection.uuid.clone(),
                "sort":{"_id":1},"batchSize":16,"allowDiskUse":false,"maxTimeMS":SERVER_TIME.as_millis() as i64};
            if hello.contains_key("setName") || hello.get_str("msg") == Ok("isdbgrid") {
                command.insert("readConcern", doc! {"level":"snapshot"});
            }
            let cursor = self.db.run_cursor_command(command).selection_criteria(primary())
                .batch_size(16).await?.with_type::<RawDocumentBuf>();
            Ok(Reader { cursor })
        }).await
    }

    pub async fn append(
        &self,
        collection: &Collection,
        record: &Record,
    ) -> Result<EditOutcome, Error> {
        if exact_document(collection.options())?.get_bool("capped") == Ok(true) {
            return Err(Error::MovementCapped);
        }
        if record_identity(&record.body, RECORD_BYTES)? != record.id {
            return Err(Error::MovementDocument);
        }
        // A drop and recreation cannot redirect a reviewed insert. Single-row
        // inserts also have a definite answer on standalone deployments when a
        // duplicate _id, secondary unique constraint or validator rejects them.
        let document =
            RawDocumentBuf::from_bytes(record.body.clone()).map_err(|_| Error::MovementDocument)?;
        let mut documents = RawArrayBuf::new();
        documents.push(document);
        let command = rawdoc! {
            "insert":collection.name.as_str(), "collectionUUID":collection.uuid.clone(),
            "ordered":true, "documents":documents,
        };
        Ok(self.write_raw(&self.db, command, true).await)
    }

    pub async fn write_keyed(
        &self,
        collection: &Collection,
        record: &Record,
        mode: MovementWriteMode,
    ) -> Result<(EditOutcome, Option<MovementRowDisposition>), Error> {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{Append, InsertMissing, Upsert};
        if mode == Append {
            let result = self.append(collection, record).await?;
            return Ok((result, (result == EditOutcome::Applied).then_some(Inserted)));
        }
        if exact_document(collection.options())?.get_bool("capped") == Ok(true) {
            return Err(Error::MovementCapped);
        }
        if record_identity(&record.body, RECORD_BYTES)? != record.id {
            return Err(Error::MovementDocument);
        }
        let replacement =
            RawDocumentBuf::from_bytes(record.body.clone()).map_err(|_| Error::MovementDocument)?;
        let filter = rawdoc! {"_id": id_filter(record)?};
        let (command, insert) = if mode == InsertMissing {
            // An existing key is a skip even if its source image would violate an
            // unrelated unique index or validator. A concurrent insert is settled
            // by its specific native key-pattern evidence below.
            if self.lookup(collection, record, Readback::Present).await? {
                return Ok((EditOutcome::Applied, Some(Skipped)));
            }
            let mut documents = RawArrayBuf::new();
            documents.push(replacement);
            (
                rawdoc! {
                    "insert": collection.name.as_str(), "collectionUUID": collection.uuid.clone(),
                    "ordered": true, "documents": documents,
                },
                true,
            )
        } else {
            // Merge a literal raw BSON document with the current native row.
            // Field names in the source are literal, including '.' and '$'.
            exact_document(&record.body)?;
            let mut objects = RawArrayBuf::new();
            objects.push("$$ROOT");
            objects.push(rawdoc! {"$literal": replacement});
            let mut pipeline = RawArrayBuf::new();
            pipeline.push(rawdoc! {"$replaceWith": {"$mergeObjects": objects}});
            let mut updates = RawArrayBuf::new();
            updates.push(rawdoc! {
                "q": filter, "u": pipeline, "multi": false, "upsert": mode == Upsert,
                "collation": {"locale": "simple"},
            });
            (
                rawdoc! {
                    "update": collection.name.as_str(), "collectionUUID": collection.uuid.clone(),
                    "ordered": true, "updates": updates,
                },
                false,
            )
        };
        let reply = match self.write_response(&self.db, command).await {
            Ok(reply) => reply,
            Err(outcome) => return Ok((outcome, None)),
        };
        if let Some(wc) = reply.get("writeConcernError") {
            return Ok((
                EditOutcome::Unknown {
                    code: wc.as_document().and_then(edit::code),
                },
                None,
            ));
        }
        if reply.contains_key("writeErrors") {
            let result = write_reply(&reply, true);
            if insert
                && matches!(result, EditOutcome::Rejected { code: Some(11000) })
                && let Ok(errors) = reply.get_array("writeErrors")
                && let [Bson::Document(error)] = errors.as_slice()
                && let Ok(pattern) = error.get_document("keyPattern")
                && pattern.len() == 1
                && pattern.contains_key("_id")
            {
                return Ok((EditOutcome::Applied, Some(Skipped)));
            }
            return Ok((result, None));
        }
        let disposition = match (insert, edit::number(reply.get("n")), reply.get("upserted")) {
            (true, Some(1), None) => Inserted,
            (false, Some(1), Some(Bson::Array(upserted))) if mode == Upsert => {
                let [Bson::Document(row)] = upserted.as_slice() else {
                    return Ok((EditOutcome::Unknown { code: None }, None));
                };
                if edit::number(row.get("index")) != Some(0) || !row.contains_key("_id") {
                    return Ok((EditOutcome::Unknown { code: None }, None));
                }
                Inserted
            }
            (false, Some(1), None) => Updated,
            (false, Some(0), None) if mode != Upsert => Skipped,
            _ => return Ok((EditOutcome::Unknown { code: None }, None)),
        };
        Ok((EditOutcome::Applied, Some(disposition)))
    }

    pub async fn verify(&self, collection: &Collection, record: &Record) -> Result<bool, Error> {
        self.lookup(collection, record, Readback::Exact).await
    }

    pub async fn verify_keyed(
        &self,
        collection: &Collection,
        record: &Record,
    ) -> Result<bool, Error> {
        self.lookup(collection, record, Readback::Fields).await
    }

    async fn lookup(
        &self,
        collection: &Collection,
        record: &Record,
        readback: Readback,
    ) -> Result<bool, Error> {
        let eq = id_filter(record)?;
        bounded(async {
            let hello = self.db.run_command(doc! {"hello":1}).selection_criteria(primary()).await?;
            if hello.get_bool("isWritablePrimary") != Ok(true) {
                return Err(Error::PrimaryUnavailable);
            }
            if self.inspect(&collection.name).await?.as_ref() != Some(collection) {
                return Err(Error::Unavailable);
            }
            let mut command = rawdoc! {"find":collection.name.as_str(),"collectionUUID":collection.uuid.clone(),
                "filter":{"_id":eq},"collation":{"locale":"simple"},
                "limit":1,"batchSize":1,"singleBatch":true,
                "maxTimeMS":SERVER_TIME.as_millis() as i64};
            if hello.contains_key("setName") {
                command.append("readConcern", rawdoc! {"level":"linearizable"});
            }
            if matches!(readback, Readback::Present) {
                command.append("projection", rawdoc! {"_id": 1});
            }
            let mut cursor = self.db.run_raw_cursor_command(command).selection_criteria(primary())
                .await?.with_type::<RawDocumentBuf>();
            if !cursor.advance().await? {
                return Ok(false);
            }
            match readback {
                Readback::Present => Ok(true),
                Readback::Exact => Ok(cursor.current().as_bytes() == record.body),
                Readback::Fields => exact_fields(&record.body, cursor.current()),
            }
        }).await
    }

    async fn write(&self, db: &Database, command: Document) -> EditOutcome {
        match RawDocumentBuf::from_document(&command) {
            Ok(command) => self.write_raw(db, command, false).await,
            Err(_) => EditOutcome::Rejected { code: None },
        }
    }

    async fn write_raw(&self, db: &Database, command: RawDocumentBuf, insert: bool) -> EditOutcome {
        match self.write_response(db, command).await {
            Ok(reply) => write_reply(&reply, insert),
            Err(outcome) => outcome,
        }
    }

    async fn write_response(
        &self,
        db: &Database,
        mut command: RawDocumentBuf,
    ) -> Result<Document, EditOutcome> {
        command.append(
            "writeConcern",
            rawdoc! {"w":"majority","wtimeout":WRITE_CONCERN_TIME},
        );
        command.append("maxTimeMS", SERVER_TIME.as_millis() as i64);
        match tokio::time::timeout(
            READ_TIME,
            db.run_raw_command(command).selection_criteria(primary()),
        )
        .await
        {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(cause)) => Err(match Error::from(cause.clone()) {
                Error::Server(48 | 361) => EditOutcome::Conflict,
                _ => edit::failed(cause),
            }),
            Err(_) => Err(EditOutcome::Unknown { code: None }),
        }
    }
}

fn exact_fields(expected: &[u8], observed: &RawDocument) -> Result<bool, Error> {
    let expected = RawDocument::from_bytes(expected).map_err(|_| Error::MovementDocument)?;
    let mut fields = HashMap::new();
    for entry in observed {
        let (key, value) = entry.map_err(|_| Error::MovementDocument)?;
        if fields.insert(key, value).is_some() {
            return Err(Error::MovementDocument);
        }
    }
    for entry in expected {
        let (key, value) = entry.map_err(|_| Error::MovementDocument)?;
        let Some(&actual) = fields.get(key) else {
            return Ok(false);
        };
        let mut expected = RawDocumentBuf::new();
        expected.append_ref(key, value);
        let mut observed = RawDocumentBuf::new();
        observed.append_ref(key, actual);
        if expected.as_bytes() != observed.as_bytes() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn id_filter(record: &Record) -> Result<RawDocumentBuf, Error> {
    let identity = RawDocument::from_bytes(&record.id).map_err(|_| Error::MovementDocument)?;
    let mut fields = identity.into_iter();
    let (field, id) = fields
        .next()
        .ok_or(Error::MovementDocument)?
        .map_err(|_| Error::MovementDocument)?;
    if field != "_id" || fields.next().is_some() {
        return Err(Error::MovementDocument);
    }
    let mut filter = RawDocumentBuf::new();
    filter.append_ref("$eq", id);
    Ok(filter)
}

fn write_reply(reply: &Document, insert: bool) -> EditOutcome {
    use EditOutcome::*;
    if let Some(wc) = reply.get("writeConcernError") {
        return Unknown {
            code: wc.as_document().and_then(edit::code),
        };
    }
    if !insert {
        return Applied;
    }
    if let Some(errors) = reply.get("writeErrors") {
        if let Some(errors) = errors.as_array()
            && let [error] = errors.as_slice()
            && let Some(error) = error.as_document()
            && edit::number(error.get("index")) == Some(0)
            && edit::number(reply.get("n")) == Some(0)
            && let Some(code) = edit::code(error)
        {
            return if code == 361 {
                Conflict
            } else {
                edit::rejected(code)
            };
        }
        return Unknown { code: None };
    }
    if edit::number(reply.get("n")) == Some(1) {
        Applied
    } else {
        Unknown { code: None }
    }
}

const COLLECTION_OPTIONS: &[&str] = &[
    "validator",
    "validationLevel",
    "validationAction",
    "collation",
];
const INDEX_OPTIONS: &[&str] = &[
    "v",
    "name",
    "key",
    "unique",
    "sparse",
    "hidden",
    "partialFilterExpression",
    "expireAfterSeconds",
    "collation",
    "wildcardProjection",
    "2dsphereIndexVersion",
    "bits",
    "min",
    "max",
];

fn sorted(doc: Document) -> Document {
    let mut entries = doc.into_iter().collect::<Vec<_>>();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    entries.into_iter().collect()
}

fn portable_options(bytes: &[u8]) -> Result<Document, String> {
    let options = exact_document(bytes).map_err(|error| error.to_string())?;
    if options
        .keys()
        .any(|field| !COLLECTION_OPTIONS.contains(&field.as_str()))
    {
        return Err("The collection has native options that this migration cannot preserve, such as capped, time-series, clustered or encrypted settings.".into());
    }
    Ok(options)
}

fn portable_index(bytes: &[u8]) -> Result<Document, String> {
    let index = exact_document(bytes).map_err(|error| error.to_string())?;
    if index
        .keys()
        .any(|field| !INDEX_OPTIONS.contains(&field.as_str()))
    {
        return Err("A collection index has native settings that cannot be reproduced exactly, including text, storage-engine or in-progress index definitions.".into());
    }
    let key = index
        .get_document("key")
        .map_err(|_| Error::InvalidResponse.to_string())?;
    if key.is_empty()
        || key
            .keys()
            .any(|field| matches!(field.as_str(), "_fts" | "_ftsx"))
    {
        return Err("This collection has a text or unrecognized index definition that cannot be replayed exactly.".into());
    }
    if index.get_str("name").is_err() || index.get_i32("v") != Ok(2) {
        return Err(
            "The collection has a legacy or unnamed index that cannot be reproduced exactly."
                .into(),
        );
    }
    Ok(index)
}

fn without_generated_collation_version(doc: &mut Document) {
    if let Ok(collation) = doc.get_document_mut("collation") {
        collation.remove("version");
    }
}

impl Definition {
    pub fn commands(
        &self,
        database: &str,
        staging: &str,
        to: &str,
    ) -> Result<Vec<Document>, String> {
        user_collection(staging).map_err(|e| e.to_string())?;
        user_collection(to).map_err(|e| e.to_string())?;
        let mut options = portable_options(&self.options)?;
        without_generated_collation_version(&mut options);
        let mut create = doc! {"create":staging};
        create.extend(options);
        let mut indexes = Vec::new();
        for bytes in &self.indexes {
            let mut index = portable_index(bytes)?;
            if index
                .get_str("name")
                .map_err(|_| Error::InvalidResponse.to_string())?
                == "_id_"
            {
                continue;
            }
            without_generated_collation_version(&mut index);
            indexes.push(index);
        }
        let mut commands = vec![create];
        if !indexes.is_empty() {
            commands.push(doc! {"createIndexes":staging, "indexes":indexes});
        }
        commands.push(doc! {"renameCollection":format!("{database}.{staging}"),
        "to":format!("{database}.{to}"), "dropTarget":false});
        Ok(commands)
    }

    pub fn preview(
        &self,
        database: &str,
        destination: &str,
    ) -> Result<Vec<(String, String)>, String> {
        Ok(self
            .commands(database, "_datastratum_staging", destination)?
            .into_iter()
            .map(|command| {
                let label = if command.contains_key("create") {
                    "Create a uniquely named staging collection with the reviewed options"
                } else if command.contains_key("createIndexes") {
                    "Create the reviewed indexes on the staging collection"
                } else {
                    "Rename the staging collection without replacing an existing destination"
                };
                (
                    label.to_owned(),
                    Bson::Document(command).into_canonical_extjson().to_string(),
                )
            })
            .collect())
    }
}

pub struct SchemaWrite {
    pub outcome: EditOutcome,
    pub message: String,
}

impl Session {
    pub async fn schema(&self, collection: &Collection) -> Result<Definition, String> {
        let current = self
            .inspect(&collection.name)
            .await
            .map_err(|error| error.to_string())?;
        if current.as_ref() != Some(collection) {
            return Err(
                "The native MongoDB collection changed while reading its definition.".into(),
            );
        }
        let options = portable_options(&collection.options)?;
        let options = encoded(&sorted(options)).map_err(|error| error.to_string())?;
        let indexes = bounded(async {
            let command = doc! {"listIndexes":&collection.name,"cursor":{"batchSize":16},
            "maxTimeMS":SERVER_TIME.as_millis() as i64};
            let mut cursor = self
                .db
                .run_cursor_command(command)
                .selection_criteria(primary())
                .batch_size(16)
                .await?
                .with_type::<RawDocumentBuf>();
            let mut indexes = Vec::new();
            let mut total = options.len();
            while cursor.advance().await? {
                let raw = cursor.current();
                total = total
                    .checked_add(raw.as_bytes().len())
                    .ok_or(Error::MovementLimit)?;
                if indexes.len() == INDEX_LIMIT || total > METADATA_BYTES {
                    return Err(Error::MovementLimit);
                }
                indexes.push(raw.as_bytes().to_vec());
            }
            Ok(indexes)
        })
        .await
        .map_err(|error| error.to_string())?;
        let mut canonical = Vec::new();
        for index in indexes {
            let index = portable_index(&index)?;
            let name = index
                .get_str("name")
                .map_err(|_| Error::InvalidResponse.to_string())?
                .to_owned();
            canonical.push((
                name,
                encoded(&sorted(index)).map_err(|error| error.to_string())?,
            ));
        }
        if !canonical.iter().any(|(name, _)| name == "_id_") {
            return Err(
                "A required native _id index could not be captured for this collection.".into(),
            );
        }
        canonical.sort_by(|left, right| left.0.cmp(&right.0));
        let current = self
            .inspect(&collection.name)
            .await
            .map_err(|error| error.to_string())?;
        if current.as_ref() != Some(collection) {
            return Err(
                "The native MongoDB collection changed while reading its definition.".into(),
            );
        }
        Ok(Definition {
            options,
            indexes: canonical.into_iter().map(|(_, index)| index).collect(),
        })
    }

    pub async fn apply_schema<Check, Checked>(
        &self,
        definition: &Definition,
        staging: &str,
        destination: &str,
        before_dispatch: Check,
    ) -> Result<SchemaWrite, String>
    where
        Check: Fn() -> Checked + Send + Sync,
        Checked: Future<Output = bool> + Send,
    {
        let mut commands = definition
            .commands(self.db.name(), staging, destination)?
            .into_iter();
        let create = commands.next().expect("collection creation command");
        for name in [destination, staging] {
            if self
                .inspect(name)
                .await
                .map_err(|e| e.to_string())?
                .is_some()
            {
                return Err("The destination or staging collection already exists.".into());
            }
        }
        if !before_dispatch().await {
            return Err("The reviewed MongoDB destination is unavailable.".into());
        }
        let outcome = self.write(&self.db, create).await;
        if outcome != EditOutcome::Applied {
            return Ok(SchemaWrite {
                outcome,
                message: format!("MongoDB did not confirm staging collection {staging}."),
            });
        }
        let partial = |detail: &str| SchemaWrite {
            outcome: EditOutcome::Unknown { code: None },
            message: format!(
                "{detail} Inspect MongoDB staging collection {staging} before another attempt."
            ),
        };
        let Ok(Some(created)) = self.inspect(staging).await else {
            return Ok(partial(
                "MongoDB created the staging collection but its native identity is unavailable.",
            ));
        };
        for mut command in commands {
            if self.inspect(staging).await.ok().flatten().as_ref() != Some(&created)
                || !before_dispatch().await
            {
                return Ok(partial(
                    "The staging collection or reviewed session changed after creation.",
                ));
            }
            let rename = command.contains_key("renameCollection");
            command.insert("collectionUUID", created.uuid.clone());
            let target = if rename {
                self.db.client().database("admin")
            } else {
                self.db.clone()
            };
            let outcome = self.write(&target, command).await;
            if outcome != EditOutcome::Applied {
                let mut receipt = partial(
                    "MongoDB did not confirm a step after creating the staging collection.",
                );
                if let EditOutcome::Denied { code }
                | EditOutcome::Rejected { code: Some(code) }
                | EditOutcome::Unknown { code: Some(code) } = outcome
                {
                    receipt.outcome = EditOutcome::Unknown { code: Some(code) };
                }
                return Ok(receipt);
            }
        }
        Ok(SchemaWrite {
            outcome: EditOutcome::Applied,
            message: "MongoDB acknowledged the reviewed collection definition.".into(),
        })
    }
}
