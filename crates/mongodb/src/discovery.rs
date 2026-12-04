use super::{Error, SERVER_TIME, bounded};
use mongodb::{Database, bson::doc};
use std::collections::BTreeSet;

const LOOKAHEAD: usize = 41;

/// MongoDB's listDatabases command returns one BSON response and has no cursor.
/// Keep only the first page of names after the cursor, even if the server's
/// returned array is unordered. The BSON response has the native wire limit.
pub async fn discover_databases(
    database: &Database,
    after: Option<&str>,
) -> Result<Vec<String>, Error> {
    let mut command = doc! {
        "listDatabases": 1,
        "authorizedDatabases": true,
        "nameOnly": true,
        "maxTimeMS": SERVER_TIME.as_millis() as i64,
    };
    if let Some(after) = after {
        command.insert("filter", doc! { "name": { "$gt": after } });
    }
    bounded(async {
        let response = database
            .client()
            .database("admin")
            .run_command(command)
            .await?;
        let databases = response
            .get_array("databases")
            .map_err(|_| Error::InvalidResponse)?;
        let mut names = BTreeSet::new();
        for entry in databases {
            let name = entry
                .as_document()
                .and_then(|document| document.get_str("name").ok())
                .filter(|name| !name.is_empty() && name.len() < 64 && !name.contains('\0'))
                .ok_or(Error::InvalidResponse)?;
            if after.is_none_or(|after| name > after) {
                names.insert(name);
                if names.len() > LOOKAHEAD {
                    names.pop_last();
                }
            }
        }
        Ok(names.into_iter().map(str::to_owned).collect())
    })
    .await
}
