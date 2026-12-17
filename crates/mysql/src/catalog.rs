//! Catalog reads run on the already admitted socket and use binary-exact identifiers.
mod ai_metadata;
pub use ai_metadata::CatalogAuthority;
pub(crate) use ai_metadata::observe_authority;
mod live_diagram;
use super::{Failure, IO_TIMEOUT, MysqlConnection};
use mysql_async::{Params, Row, Value, prelude::Queryable};
use std::fmt;

const NAME_BYTES: usize = 256;
const TYPE_BYTES: usize = 4096;
const PAGE_BYTES: usize = 256 * 1024;
const OBJECT_ROWS: usize = 25;
const COLUMN_ROWS: usize = 50;

const DATABASES: &str = r"
SELECT CAST(SCHEMA_NAME AS BINARY)
FROM information_schema.SCHEMATA
WHERE CAST(SCHEMA_NAME AS BINARY) > CAST(? AS BINARY)
ORDER BY CAST(SCHEMA_NAME AS BINARY)
LIMIT 41";

// Casting the returned text to binary prevents character-set rewriting in
// transport. Metadata names are bounded by the server's identifier limit.
const OBJECTS: &str = r"
SELECT /* datastratum_catalog_objects */
       CAST(t.TABLE_NAME AS BINARY), CAST(t.TABLE_TYPE AS BINARY), CAST(t.ENGINE AS BINARY)
FROM information_schema.TABLES AS t
WHERE t.TABLE_SCHEMA = ? AND CAST(t.TABLE_SCHEMA AS BINARY) = CAST(? AS BINARY)
  AND t.TABLE_TYPE IN ('BASE TABLE', 'VIEW')
  AND LOCATE(LOWER(?), LOWER(t.TABLE_NAME)) > 0
  AND CAST(t.TABLE_NAME AS BINARY) > CAST(? AS BINARY)
ORDER BY CAST(t.TABLE_NAME AS BINARY)
LIMIT 26";

const COMPLETE_OBJECTS: &str = r"
SELECT CAST(TABLE_NAME AS BINARY), CAST(TABLE_TYPE AS BINARY)
FROM information_schema.TABLES
WHERE TABLE_SCHEMA = ? AND BINARY TABLE_SCHEMA = BINARY ?
  AND TABLE_TYPE IN ('BASE TABLE', 'VIEW') AND LOCATE(LOWER(?), LOWER(TABLE_NAME)) = 1
ORDER BY BINARY TABLE_NAME LIMIT 50";
const COMPLETE_COLUMNS: &str = r"
SELECT CAST(COLUMN_NAME AS BINARY), CAST(IF(OCTET_LENGTH(COLUMN_TYPE) <= 4096, COLUMN_TYPE, DATA_TYPE) AS BINARY)
FROM information_schema.COLUMNS
WHERE TABLE_SCHEMA = ? AND BINARY TABLE_SCHEMA = BINARY ?
  AND TABLE_NAME = ? AND BINARY TABLE_NAME = BINARY ? AND LOCATE(LOWER(?), LOWER(COLUMN_NAME)) = 1
ORDER BY ORDINAL_POSITION LIMIT 50";

// MariaDB can expose KEY_COLUMN_USAGE to SELECT-only accounts while hiding
// TABLE_CONSTRAINTS. Corroborate the explicitly named nonforeign PRIMARY
// constraint and its ordinal against its unique PRIMARY index.
// The outer TABLES row distinguishes a vanished object from an empty visible
// column page. Validate its current kind and engine on each inspection.
// A native type can be a very large ENUM or SET. Return NULL for an oversized
// definition inside the server, before it can hit the packet or page limit.
const COLUMNS: &str = r"
SELECT /* datastratum_catalog_columns */
       CAST(t.TABLE_TYPE AS BINARY), CAST(t.ENGINE AS BINARY), c.ORDINAL_POSITION,
       CAST(c.COLUMN_NAME AS BINARY),
       CASE WHEN OCTET_LENGTH(c.COLUMN_TYPE) <= 4096 THEN CAST(c.COLUMN_TYPE AS BINARY) END,
       CAST(c.IS_NULLABLE AS BINARY), pk.position_in_key
FROM information_schema.TABLES AS t
LEFT JOIN information_schema.COLUMNS AS c
  ON CAST(c.TABLE_SCHEMA AS BINARY) = CAST(t.TABLE_SCHEMA AS BINARY)
 AND CAST(c.TABLE_NAME AS BINARY) = CAST(t.TABLE_NAME AS BINARY)
 AND c.ORDINAL_POSITION > ?
LEFT JOIN (
  SELECT k.TABLE_SCHEMA, k.TABLE_NAME, k.COLUMN_NAME, k.ORDINAL_POSITION AS position_in_key
  FROM information_schema.KEY_COLUMN_USAGE AS k
  JOIN information_schema.STATISTICS AS i
    ON CAST(i.INDEX_SCHEMA AS BINARY) = CAST(k.CONSTRAINT_SCHEMA AS BINARY)
   AND CAST(i.TABLE_SCHEMA AS BINARY) = CAST(k.TABLE_SCHEMA AS BINARY)
   AND CAST(i.TABLE_NAME AS BINARY) = CAST(k.TABLE_NAME AS BINARY)
   AND CAST(i.COLUMN_NAME AS BINARY) = CAST(k.COLUMN_NAME AS BINARY)
   AND i.INDEX_NAME = 'PRIMARY' AND i.NON_UNIQUE = 0 AND i.SEQ_IN_INDEX = k.ORDINAL_POSITION
  WHERE k.CONSTRAINT_NAME = 'PRIMARY' AND k.REFERENCED_TABLE_NAME IS NULL
    AND k.POSITION_IN_UNIQUE_CONSTRAINT IS NULL
    AND k.TABLE_SCHEMA = ? AND k.TABLE_NAME = ?
) AS pk
  ON CAST(pk.TABLE_SCHEMA AS BINARY) = CAST(c.TABLE_SCHEMA AS BINARY)
 AND CAST(pk.TABLE_NAME AS BINARY) = CAST(c.TABLE_NAME AS BINARY)
 AND CAST(pk.COLUMN_NAME AS BINARY) = CAST(c.COLUMN_NAME AS BINARY)
WHERE t.TABLE_SCHEMA = ? AND CAST(t.TABLE_SCHEMA AS BINARY) = CAST(? AS BINARY)
  AND t.TABLE_NAME = ? AND CAST(t.TABLE_NAME AS BINARY) = CAST(? AS BINARY)
  AND t.TABLE_TYPE IN ('BASE TABLE', 'VIEW')
ORDER BY c.ORDINAL_POSITION
LIMIT 51";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogObject {
    pub name: String,
    pub object_type: String,
    pub engine: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogColumn {
    pub ordinal: u32,
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub primary_key_position: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectPage {
    pub objects: Vec<CatalogObject>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnPage {
    pub columns: Vec<CatalogColumn>,
    pub next: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogFailure {
    Invalid,
    DatabaseRequired,
    Denied,
    Gone,
    Limit,
    Timeout,
    Connection,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogError {
    pub kind: CatalogFailure,
    pub code: Option<u16>,
    pub sqlstate: Option<String>,
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            CatalogFailure::Invalid => "The catalog request is invalid.",
            CatalogFailure::DatabaseRequired => "Choose a database before browsing its objects.",
            CatalogFailure::Denied => "The server denied the catalog read.",
            CatalogFailure::Gone => "This object changed or is no longer visible.",
            CatalogFailure::Limit => "The native definition exceeds the catalog byte limit.",
            CatalogFailure::Timeout => "The catalog read timed out.",
            CatalogFailure::Connection => "The database session ended.",
            CatalogFailure::Unavailable => "The catalog read was unavailable.",
        })
    }
}
impl std::error::Error for CatalogError {}

impl From<CatalogFailure> for CatalogError {
    fn from(kind: CatalogFailure) -> Self {
        Self {
            kind,
            code: None,
            sqlstate: None,
        }
    }
}

impl CatalogError {
    pub(crate) fn driver(error: mysql_async::Error) -> Self {
        let fatal = error.is_fatal();
        let sanitized = super::Error::from_driver(error, Failure::Unavailable);
        let kind = match sanitized.code {
            Some(1044 | 1045 | 1142 | 1143 | 1227 | 1370) => CatalogFailure::Denied,
            Some(1051 | 1146) => CatalogFailure::Gone,
            Some(1927 | 2006 | 2013 | 4031) => CatalogFailure::Connection,
            Some(1969 | 3024) => CatalogFailure::Timeout,
            _ if fatal => CatalogFailure::Connection,
            _ => CatalogFailure::Unavailable,
        };
        Self {
            kind,
            code: sanitized.code,
            sqlstate: sanitized.sqlstate,
        }
    }
}

fn name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= NAME_BYTES && s.chars().count() <= 64 && !s.contains('\0')
}

fn string(row: &Row, index: usize, max_bytes: usize) -> Result<String, CatalogError> {
    let Some(Value::Bytes(bytes)) = row.as_ref(index) else {
        return Err(CatalogFailure::Unavailable.into());
    };
    if bytes.len() > max_bytes {
        return Err(CatalogFailure::Limit.into());
    }
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| CatalogFailure::Unavailable.into())
}

fn optional_string(row: &Row, index: usize) -> Result<Option<String>, CatalogError> {
    match row.as_ref(index) {
        Some(Value::NULL) => Ok(None),
        _ => string(row, index, NAME_BYTES).map(Some),
    }
}

fn ordinal(row: &Row, index: usize) -> Result<Option<u32>, CatalogError> {
    let value = match row.as_ref(index) {
        Some(Value::NULL) => return Ok(None),
        Some(Value::UInt(n)) => u32::try_from(*n).ok(),
        Some(Value::Int(n)) => u32::try_from(*n).ok(),
        _ => None,
    };
    value
        .filter(|n| *n > 0)
        .map(Some)
        .ok_or_else(|| CatalogFailure::Unavailable.into())
}

impl MysqlConnection {
    async fn catalog_rows(
        &mut self,
        query: &'static str,
        params: Params,
        max_rows: usize,
    ) -> Result<Vec<Row>, CatalogError> {
        self.catalog_rows_bounded(query, params, max_rows, PAGE_BYTES)
            .await
    }

    async fn catalog_rows_bounded(
        &mut self,
        query: &'static str,
        params: Params,
        max_rows: usize,
        max_bytes: usize,
    ) -> Result<Vec<Row>, CatalogError> {
        if !self.usable {
            return Err(CatalogFailure::Connection.into());
        }
        // A canceled future can leave an in-flight prepared result; never admit
        // further work on that socket until its entire response is accounted for.
        self.usable = false;
        let result = tokio::time::timeout(IO_TIMEOUT, async {
            let mut results = self
                .conn
                .exec_iter(query, params)
                .await
                .map_err(CatalogError::driver)?;
            let mut rows = Vec::new();
            let mut bytes = 0;
            while let Some(row) = results.next().await.map_err(CatalogError::driver)? {
                for i in 0..row.len() {
                    bytes += match row.as_ref(i) {
                        Some(Value::Bytes(b)) => b.len(),
                        _ => 8,
                    };
                }
                // The static SQL bounds every field and the number of rows.
                // An unexpected server response cannot be used for further reads.
                if rows.len() >= max_rows || bytes > max_bytes {
                    return Err(CatalogFailure::Connection.into());
                }
                rows.push(row);
            }
            if !results.is_empty() {
                return Err(CatalogFailure::Connection.into());
            }
            Ok(rows)
        })
        .await
        .map_err(|_| CatalogError::from(CatalogFailure::Timeout))
        .and_then(|read| read);
        self.usable = !matches!(&result, Err(e) if matches!(e.kind, CatalogFailure::Timeout | CatalogFailure::Connection));
        result
    }

    pub async fn list_objects(&mut self, after: Option<&str>) -> Result<ObjectPage, CatalogError> {
        self.find_objects(after, "").await
    }

    pub async fn find_objects(
        &mut self,
        after: Option<&str>,
        search: &str,
    ) -> Result<ObjectPage, CatalogError> {
        if after.is_some_and(|s| !name_ok(s)) || !search.is_empty() && !name_ok(search) {
            return Err(CatalogFailure::Invalid.into());
        }
        let db = self
            .report
            .database
            .as_deref()
            .ok_or(CatalogFailure::DatabaseRequired)?;
        let parameters = (db, db, search, after.unwrap_or("")).into();
        let rows = self
            .catalog_rows(OBJECTS, parameters, OBJECT_ROWS + 1)
            .await?;
        let more = rows.len() > OBJECT_ROWS;
        let mut objects = Vec::new();
        for row in rows.iter().take(OBJECT_ROWS) {
            objects.push(CatalogObject {
                name: string(row, 0, NAME_BYTES)?,
                object_type: string(row, 1, NAME_BYTES)?,
                engine: optional_string(row, 2)?,
            });
        }
        let next = objects.last().filter(|_| more).map(|o| o.name.clone());
        Ok(ObjectPage { objects, next })
    }

    /// MySQL and MariaDB expose only schemas visible to the authenticated account.
    pub async fn discover_databases(
        &mut self,
        after: Option<&str>,
    ) -> Result<Vec<String>, CatalogError> {
        if after.is_some_and(|name| !name_ok(name)) {
            return Err(CatalogFailure::Invalid.into());
        }
        self.catalog_rows(DATABASES, (after.unwrap_or(""),).into(), 41)
            .await?
            .iter()
            .map(|row| string(row, 0, NAME_BYTES))
            .collect()
    }

    pub async fn complete_catalog(
        &mut self,
        table: Option<&str>,
        prefix: &str,
    ) -> Result<Vec<datastratum_core::Column>, CatalogError> {
        if table.is_some_and(|name| !name_ok(name)) || !prefix.is_empty() && !name_ok(prefix) {
            return Err(CatalogFailure::Invalid.into());
        }
        let db = self
            .report
            .database
            .as_deref()
            .ok_or(CatalogFailure::DatabaseRequired)?;
        let (sql, params) = match table {
            Some(name) => (COMPLETE_COLUMNS, (db, db, name, name, prefix).into()),
            None => (COMPLETE_OBJECTS, (db, db, prefix).into()),
        };
        self.catalog_rows(sql, params, 50)
            .await?
            .iter()
            .map(|row| {
                Ok(datastratum_core::Column {
                    name: string(row, 0, NAME_BYTES)?,
                    native_type: string(row, 1, TYPE_BYTES)?,
                })
            })
            .collect()
    }

    pub async fn list_columns(
        &mut self,
        object: &CatalogObject,
        after: Option<u32>,
    ) -> Result<ColumnPage, CatalogError> {
        if !name_ok(&object.name)
            || !matches!(object.object_type.as_str(), "BASE TABLE" | "VIEW")
            || object.engine.as_deref().is_some_and(|s| !name_ok(s))
            || after == Some(0)
        {
            return Err(CatalogFailure::Invalid.into());
        }
        let db = self
            .report
            .database
            .as_deref()
            .ok_or(CatalogFailure::DatabaseRequired)?;
        let name = object.name.as_str();
        let parameters = (after.unwrap_or(0), db, name, db, db, name, name).into();
        let rows = self
            .catalog_rows(COLUMNS, parameters, COLUMN_ROWS + 1)
            .await?;
        let row = rows.first().ok_or(CatalogFailure::Gone)?;
        if string(row, 0, NAME_BYTES)? != object.object_type
            || optional_string(row, 1)? != object.engine
        {
            return Err(CatalogFailure::Gone.into());
        }
        let more = rows.len() > COLUMN_ROWS;
        let mut columns = Vec::new();
        for row in rows.iter().take(COLUMN_ROWS) {
            let Some(ordinal_position) = ordinal(row, 2)? else {
                continue;
            };
            if row.as_ref(4) == Some(&Value::NULL) {
                return Err(CatalogFailure::Limit.into());
            }
            columns.push(CatalogColumn {
                ordinal: ordinal_position,
                name: string(row, 3, NAME_BYTES)?,
                native_type: string(row, 4, TYPE_BYTES)?,
                nullable: match string(row, 5, 3)?.as_str() {
                    "YES" => true,
                    "NO" => false,
                    _ => return Err(CatalogFailure::Unavailable.into()),
                },
                primary_key_position: ordinal(row, 6)?,
            });
        }
        let next = columns.last().filter(|_| more).map(|c| c.ordinal);
        Ok(ColumnPage { columns, next })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_native_denial_code_and_state_without_server_detail() {
        let driver = mysql_async::Error::Server(mysql_async::ServerError {
            code: 1142,
            state: "42000".into(),
            message: "synthetic private account and object details".into(),
        });
        let error = CatalogError::driver(driver);
        assert_eq!(error.kind, CatalogFailure::Denied);
        assert_eq!(error.code, Some(1142));
        assert_eq!(error.sqlstate.as_deref(), Some("42000"));
        assert!(!format!("{error:?} {error}").contains("synthetic"));
    }
}
