use crate::{Error, collection_name, inspector, valid_collection};
use datastratum_core::{
    DiagramColumn, DiagramEngine, DiagramFact, DiagramObject, DiagramObjectKind, DiagramObjectRef,
    DiagramPage, LiveDiagram, MONGO_MAX_DOCUMENT_BYTES,
};
use mongodb::{
    Database,
    bson::{Bson, Document, RawDocumentBuf, Regex, doc},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::time::timeout;

const COLLECTIONS: usize = 24;
const SAMPLES: usize = 4;
const FIELDS: usize = 24;
const INDEXES: usize = 12;
const COMMAND_TIME: Duration = Duration::from_millis(600);

pub(crate) fn search_pattern(search: &str) -> String {
    let mut pattern = String::new();
    for ch in search.chars() {
        if ".^$*+?()[]{}|\\".contains(ch) {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern
}

pub async fn live_diagram(database: &Database, page: &DiagramPage) -> Result<LiveDiagram, Error> {
    if page.search.len() > 255
        || page.search.contains('\0')
        || page
            .after
            .iter()
            .chain(&page.exact)
            .any(|object| !object.schema.is_empty() || !valid_collection(&object.name))
        || page.related_to.is_some()
    {
        return Err(Error::CollectionName);
    }
    let (names, more) = timeout(Duration::from_secs(5), async {
        let mut filter = doc! {"type":"collection"};
        let mut name = Document::new();
        if let Some(after) = &page.after {
            name.insert("$gt", &after.name);
        }
        if let Some(exact) = &page.exact {
            name.insert("$eq", &exact.name);
        }
        if !page.search.is_empty() {
            name.insert("$regex", Regex { pattern: search_pattern(&page.search), options: "i".into() });
        }
        if !name.is_empty() {
            filter.insert("name", name);
        }
        let command = doc! {"listCollections":1,"nameOnly":true,"authorizedCollections":true,"filter":filter,
            "cursor":{"batchSize":64},"maxTimeMS":4000};
        let mut cursor = database.run_cursor_command(command).batch_size(64).await?.with_type::<RawDocumentBuf>();
        // listCollections has no sort option. Keep only the smallest names
        // from the native name window, independent of catalog cursor order.
        let mut names = BTreeSet::new();
        while cursor.advance().await? {
            names.insert(collection_name(cursor.current())?.to_owned());
            if names.len() > COLLECTIONS + 1 {
                names.pop_last();
            }
        }
        let more = names.len() > COLLECTIONS;
        if more {
            names.pop_last();
        }
        Ok::<_, Error>((names, more))
    }).await.map_err(|_| Error::TimedOut)??;
    let mut diagram = LiveDiagram {
        engine: DiagramEngine::Mongodb,
        database: database.name().to_owned(),
        objects: Vec::with_capacity(names.len()),
        relationships: Vec::new(),
        notes: vec![
            "MongoDB document references are managed by the application. The diagram shows collection metadata and sampled fields.".into(),
            "Field types come from up to four visible documents per collection. Validation rules and indexes are shown when the connected account can read their metadata.".into(),
        ],
        next_after: names.last().filter(|_| more).map(|name| DiagramObjectRef::new("", name)),
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    for name in names {
        let mut object = DiagramObject {
            schema: String::new(),
            name,
            kind: DiagramObjectKind::Collection,
            columns: Vec::new(),
            details: Vec::new(),
        };
        if page.names_only == Some(true) {
            diagram.objects.push(object);
            continue;
        }
        if tokio::time::Instant::now() >= deadline {
            object
                .details
                .push(fact("Details", "The metadata time limit was reached."));
        } else {
            let (fields, indexes, validator) = tokio::join!(
                timeout(COMMAND_TIME, samples(database, &object.name)),
                timeout(COMMAND_TIME, indexes(database, &object.name)),
                timeout(COMMAND_TIME, validator(database, &object.name)),
            );
            match fields {
                Ok(Ok((columns, sampled))) => {
                    object.columns = columns;
                    object
                        .details
                        .push(fact("Documents sampled", sampled.to_string()));
                }
                _ => object.details.push(fact(
                    "Sample",
                    "Document fields unavailable for this capture.",
                )),
            }
            match indexes {
                Ok(Ok(indexes)) if indexes.is_empty() => {
                    object.details.push(fact("Indexes", "No visible indexes."))
                }
                Ok(Ok(indexes)) => object.details.extend(indexes),
                _ => object.details.push(fact(
                    "Indexes",
                    "Index metadata unavailable for this capture.",
                )),
            }
            if let Ok(Ok(Some(validator))) = validator {
                add_declared_fields(&mut object, &validator);
                let serialized = Bson::Document(validator)
                    .into_canonical_extjson()
                    .to_string();
                let value = if serialized.len() <= 2048 {
                    serialized
                } else {
                    "Present · exceeds diagram display limit".into()
                };
                object.details.push(fact("Validator", value));
            }
        }
        diagram.objects.push(object);
    }
    diagram.objects.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(diagram)
}

fn fact(label: &str, value: impl Into<String>) -> DiagramFact {
    DiagramFact {
        label: label.to_owned(),
        value: value.into(),
    }
}

async fn samples(database: &Database, name: &str) -> Result<(Vec<DiagramColumn>, usize), Error> {
    let mut cursor = database
        .collection::<RawDocumentBuf>(name)
        .find(doc! {})
        .limit(SAMPLES as i64)
        .batch_size(SAMPLES as u32)
        .max_time(COMMAND_TIME)
        .await?;
    let mut fields = BTreeMap::<String, BTreeSet<&str>>::new();
    let mut sampled = 0;
    while sampled < SAMPLES && cursor.advance().await? {
        let raw = cursor.current();
        if raw.as_bytes().len() > MONGO_MAX_DOCUMENT_BYTES {
            continue;
        }
        sampled += 1;
        for pair in raw {
            let (name, value) = pair.map_err(|_| Error::InvalidResponse)?;
            if name.len() <= 255 && (fields.len() < FIELDS || fields.contains_key(name)) {
                fields
                    .entry(name.to_owned())
                    .or_default()
                    .insert(inspector::native_type(value));
            }
        }
    }
    let columns = fields
        .into_iter()
        .map(|(name, types)| DiagramColumn {
            name,
            native_type: types.into_iter().collect::<Vec<_>>().join(" / "),
            nullable: None,
            primary_key_position: None,
        })
        .collect();
    Ok((columns, sampled))
}

async fn indexes(database: &Database, name: &str) -> Result<Vec<DiagramFact>, Error> {
    let command = doc! {"listIndexes":name,"cursor":{"batchSize":INDEXES as i32},"maxTimeMS":COMMAND_TIME.as_millis() as i64};
    let mut cursor = database
        .run_cursor_command(command)
        .await?
        .with_type::<RawDocumentBuf>();
    let mut result = Vec::new();
    for _ in 0..INDEXES {
        if !cursor.advance().await? {
            break;
        }
        let entry = cursor.current();
        let name = entry.get_str("name").map_err(|_| Error::InvalidResponse)?;
        let index = entry
            .get_document("key")
            .map_err(|_| Error::InvalidResponse)?;
        if index.as_bytes().len() <= 2048 && name.len() <= 255 {
            let key =
                mongodb::bson::Document::try_from(index).map_err(|_| Error::InvalidResponse)?;
            result.push(fact(
                "Index",
                format!(
                    "{name} · {}",
                    mongodb::bson::Bson::Document(key).into_canonical_extjson()
                ),
            ));
        }
    }
    Ok(result)
}

async fn validator(database: &Database, name: &str) -> Result<Option<Document>, Error> {
    let command = doc! {"listCollections":1,"nameOnly":false,"filter":{"name":name,"type":"collection"},
    "cursor":{"batchSize":1},"maxTimeMS":COMMAND_TIME.as_millis() as i64};
    let mut cursor = database
        .run_cursor_command(command)
        .await?
        .with_type::<RawDocumentBuf>();
    if !cursor.advance().await? {
        return Ok(None);
    }
    let raw = cursor.current();
    let Ok(rule) = raw
        .get_document("options")
        .and_then(|options| options.get_document("validator"))
    else {
        return Ok(None);
    };
    if rule.as_bytes().len() > MONGO_MAX_DOCUMENT_BYTES {
        return Err(Error::InvalidResponse);
    }
    let rule = mongodb::bson::Document::try_from(rule).map_err(|_| Error::InvalidResponse)?;
    Ok(Some(rule))
}

fn add_declared_fields(object: &mut DiagramObject, validator: &Document) {
    let Ok(schema) = validator.get_document("$jsonSchema") else {
        return;
    };
    let Ok(properties) = schema.get_document("properties") else {
        return;
    };
    for (name, rule) in properties.into_iter().take(FIELDS) {
        let Some(rule) = rule.as_document() else {
            continue;
        };
        let values = match rule.get("bsonType") {
            Some(Bson::String(kind)) => vec![kind.as_str()],
            Some(Bson::Array(kinds)) if kinds.len() <= 16 => {
                kinds.iter().filter_map(Bson::as_str).collect()
            }
            _ => continue,
        };
        if name.len() > 255 || values.is_empty() || values.iter().any(|name| name.len() > 32) {
            continue;
        }
        let declared = format!("Declared {}", values.join(" / "));
        if let Some(column) = object.columns.iter_mut().find(|field| field.name == *name) {
            column.native_type = format!("{declared} · Observed {}", column.native_type);
        } else {
            object.columns.push(DiagramColumn {
                name: name.clone(),
                native_type: declared,
                nullable: None,
                primary_key_position: None,
            });
        }
    }
    object.columns.sort_by(|a, b| a.name.cmp(&b.name));
}
