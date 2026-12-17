use super::{Error, SERVER_TIME, bounded};
use mongodb::{
    Database,
    bson::{Document, doc, oid::ObjectId},
};
use std::collections::BTreeSet;

const LOOKAHEAD: usize = 41;

#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub struct CatalogAuthority {
    process: ObjectId,
    accounts: Vec<(String, String)>,
    roles: Vec<(String, String)>,
}

pub async fn catalog_authority(database: &Database) -> Result<CatalogAuthority, Error> {
    bounded(async {
        let admin = database.client().database("admin");
        let hello = admin.run_command(doc! { "hello": 1 }).await?;
        let process = hello
            .get_document("topologyVersion")
            .and_then(|topology| topology.get_object_id("processId"))
            .map_err(|_| Error::Unavailable)?;
        let status = admin
            .run_command(doc! { "connectionStatus": 1, "showPrivileges": false })
            .await?;
        let auth = status
            .get_document("authInfo")
            .map_err(|_| Error::InvalidResponse)?;
        Ok(CatalogAuthority {
            process,
            accounts: principals(auth, "authenticatedUsers", "user")?,
            roles: principals(auth, "authenticatedUserRoles", "role")?,
        })
    })
    .await
}

fn principals(auth: &Document, key: &str, name: &str) -> Result<Vec<(String, String)>, Error> {
    let records = auth.get_array(key).map_err(|_| Error::InvalidResponse)?;
    if records.len() > 256 {
        return Err(Error::InvalidResponse);
    }
    let mut result = Vec::with_capacity(records.len());
    for item in records {
        let item = item.as_document().ok_or(Error::InvalidResponse)?;
        let name = item.get_str(name).map_err(|_| Error::InvalidResponse)?;
        let db = item.get_str("db").map_err(|_| Error::InvalidResponse)?;
        if name.is_empty() || name.len() > 1024 || db.is_empty() || db.len() > 63 {
            return Err(Error::InvalidResponse);
        }
        result.push((db.to_owned(), name.to_owned()));
    }
    result.sort_unstable();
    Ok(result)
}

/// MongoDB's listDatabases command returns one BSON response and has no cursor.
/// Keep only the first page of names after the cursor, even if the server's
/// returned array is unordered. The BSON response has the native wire limit.
pub async fn discover_databases(
    database: &Database,
    after: Option<&str>,
) -> Result<Vec<String>, Error> {
    database_names(database, after, None, LOOKAHEAD, false).await
}

pub async fn catalog_databases(
    database: &Database,
    exact: Option<&str>,
) -> Result<Vec<String>, Error> {
    if exact.is_some_and(|name| name.is_empty() || name.len() > 63 || name.contains('\0')) {
        return Err(Error::InvalidResponse);
    }
    database_names(database, None, exact, 1025, true).await
}

async fn database_names(
    database: &Database,
    after: Option<&str>,
    exact: Option<&str>,
    limit: usize,
    reject_duplicates: bool,
) -> Result<Vec<String>, Error> {
    let mut command = doc! {
        "listDatabases": 1,
        "authorizedDatabases": true,
        "nameOnly": true,
        "maxTimeMS": SERVER_TIME.as_millis() as i64,
    };
    if let Some(exact) = exact {
        command.insert("filter", doc! { "name": exact });
    } else if let Some(after) = after {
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
            if after.is_none_or(|after| name > after) && exact.is_none_or(|exact| name == exact) {
                if !names.insert(name) && reject_duplicates {
                    return Err(Error::InvalidResponse);
                }
                if names.len() > limit {
                    names.pop_last();
                }
            }
        }
        Ok(names.into_iter().map(str::to_owned).collect())
    })
    .await
}
