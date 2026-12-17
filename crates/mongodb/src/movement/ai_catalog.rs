use super::{Independent, primary, user_collection};
use crate::{Error, SERVER_TIME, bounded, collection_name};
use mongodb::bson::{RawBsonRef, RawDocumentBuf, Regex, doc};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const CATALOG_PAGE: usize = 25;

impl Independent {
    /// Resolve a deterministic page without sampling documents or reading view definitions.
    pub async fn catalog_collections(
        &self,
        after: Option<&str>,
        search: &str,
    ) -> Result<(Vec<String>, bool), Error> {
        if search.len() > 255
            || search.contains('\0')
            || after.is_some_and(|name| user_collection(name).is_err())
        {
            return Err(Error::CollectionName);
        }
        bounded(async {
            let mut name =
                doc! {"$not": Regex { pattern: "^system[.]|[$]".into(), options: String::new() }};
            if let Some(after) = after {
                name.insert("$gt", after);
            }
            if !search.is_empty() {
                name.insert(
                    "$regex",
                    Regex {
                        pattern: crate::diagram::search_pattern(search),
                        options: "i".into(),
                    },
                );
            }
            let command = doc! {
                "listCollections":1,"nameOnly":true,"authorizedCollections":true,
                "filter":{"type":"collection", "name":name},"cursor":{"batchSize":32},
                "maxTimeMS":SERVER_TIME.as_millis() as i64,
            };
            let mut cursor = self
                .db
                .run_cursor_command(command)
                .batch_size(32)
                .await?
                .with_type::<RawDocumentBuf>();
            let mut names = BTreeSet::new();
            while cursor.advance().await? {
                let name = collection_name(cursor.current())?;
                retain_catalog_name(&mut names, name);
            }
            let more = names.len() > CATALOG_PAGE;
            if more {
                names.pop_last();
            }
            Ok((names.into_iter().collect(), more))
        })
        .await
    }

    pub async fn catalog_collection_visible(&self, name: &str) -> Result<bool, Error> {
        user_collection(name)?;
        bounded(async {
            let command = doc! {
                "listCollections": 1, "nameOnly": true, "authorizedCollections": true,
                "filter": {"name": name, "type": "collection"}, "cursor": {"batchSize": 1},
                "maxTimeMS": SERVER_TIME.as_millis() as i64,
            };
            let mut cursor = self
                .db
                .run_cursor_command(command)
                .batch_size(1)
                .await?
                .with_type::<RawDocumentBuf>();
            if !cursor.advance().await? {
                return Ok(false);
            }
            if collection_name(cursor.current())? != name {
                return Err(Error::InvalidResponse);
            }
            Ok(true)
        })
        .await
    }

    /// Only index key metadata is disclosed. Partial filters, wildcard
    /// projections, collation details and other free-form definitions stay private.
    pub async fn catalog_indexes(&self, name: &str) -> Result<Vec<Value>, Error> {
        user_collection(name)?;
        bounded(async {
            let command = doc! {
                "listIndexes": name, "cursor": {"batchSize": 8},
                "maxTimeMS": SERVER_TIME.as_millis() as i64,
            };
            let mut cursor = self
                .db
                .run_cursor_command(command)
                .selection_criteria(primary())
                .batch_size(8)
                .await?
                .with_type::<RawDocumentBuf>();
            let mut indexes = Vec::new();
            let mut native_bytes = 0;
            while cursor.advance().await? {
                let raw = cursor.current();
                native_bytes += raw.as_bytes().len();
                if indexes.len() >= 64 || native_bytes > 64 * 1024 {
                    return Err(Error::MovementLimit);
                }
                let name = raw.get_str("name").map_err(|_| Error::InvalidResponse)?;
                if name.len() > 255 || name.chars().any(char::is_control) {
                    return Err(Error::InvalidResponse);
                }
                let native_keys = raw
                    .get_document("key")
                    .map_err(|_| Error::InvalidResponse)?;
                let mut keys = Vec::new();
                for entry in native_keys {
                    let (field, kind) = entry.map_err(|_| Error::InvalidResponse)?;
                    if field.len() > 255 || field.chars().any(char::is_control) || keys.len() >= 32
                    {
                        return Err(Error::InvalidResponse);
                    }
                    let kind = match kind {
                        RawBsonRef::Int32(1) | RawBsonRef::Int64(1) => "ascending",
                        RawBsonRef::Int32(-1) | RawBsonRef::Int64(-1) => "descending",
                        RawBsonRef::String(
                            value @ ("hashed" | "text" | "2d" | "2dsphere" | "geoHaystack"
                            | "columnstore"),
                        ) => value,
                        _ => "native",
                    };
                    keys.push(json!({"column": field, "kind": kind}));
                }
                indexes.push(json!({
                    "name": name, "keys": keys,
                    "unique": name == "_id_" || raw.get_bool("unique").unwrap_or(false),
                    "partial": raw.get_document("partialFilterExpression").is_ok(),
                }));
            }
            Ok(indexes)
        })
        .await
    }

    pub async fn catalog_estimated_count(&self, name: &str) -> Result<u64, Error> {
        user_collection(name)?;
        bounded(async {
            self.db
                .collection::<RawDocumentBuf>(name)
                .estimated_document_count()
                .max_time(SERVER_TIME)
                .await
                .map_err(Into::into)
        })
        .await
    }
}

fn retain_catalog_name(names: &mut BTreeSet<String>, name: &str) {
    if user_collection(name).is_ok() && !name.chars().any(char::is_control) {
        names.insert(name.to_owned());
        if names.len() > CATALOG_PAGE + 1 {
            names.pop_last();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_names_do_not_consume_the_page_or_its_cursor() {
        let mut names = BTreeSet::new();
        for number in (0..60).rev() {
            retain_catalog_name(&mut names, &format!("system.reserved{number:02}"));
            retain_catalog_name(&mut names, &format!("$reserved{number:02}"));
            retain_catalog_name(&mut names, &format!("user{number:02}"));
        }
        assert_eq!(names.len(), CATALOG_PAGE + 1);
        assert_eq!(names.last().map(String::as_str), Some("user25"));
        names.pop_last();
        assert_eq!(names.last().map(String::as_str), Some("user24"));
    }
}
