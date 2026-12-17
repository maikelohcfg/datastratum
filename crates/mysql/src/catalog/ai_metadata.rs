use super::{
    CatalogError, CatalogFailure, CatalogObject, MysqlConnection, NAME_BYTES, name_ok,
    optional_string, string,
};
use crate::{Error, Failure, Family, IO_TIMEOUT, Report};
use mysql_async::{Conn, Params, prelude::Queryable};
use serde_json::{Value, json};

const OBJECT: &str = "SELECT CAST(TABLE_NAME AS BINARY), CAST(TABLE_TYPE AS BINARY), CAST(ENGINE AS BINARY)
    FROM information_schema.TABLES WHERE TABLE_SCHEMA=? AND BINARY TABLE_SCHEMA=BINARY ?
    AND TABLE_NAME=? AND BINARY TABLE_NAME=BINARY ? AND TABLE_TYPE IN ('BASE TABLE','VIEW') LIMIT 1";
const INDEXES: &str = "SELECT CAST(s.INDEX_NAME AS BINARY),s.SEQ_IN_INDEX,CAST(c.COLUMN_NAME AS BINARY),
        CAST(s.INDEX_TYPE AS BINARY),CAST(s.COLLATION AS BINARY),s.SUB_PART,s.NON_UNIQUE
    FROM information_schema.STATISTICS s
    LEFT JOIN information_schema.COLUMNS c ON BINARY c.TABLE_SCHEMA=BINARY s.TABLE_SCHEMA
        AND BINARY c.TABLE_NAME=BINARY s.TABLE_NAME AND BINARY c.COLUMN_NAME=BINARY s.COLUMN_NAME
    WHERE s.TABLE_SCHEMA=? AND BINARY s.TABLE_SCHEMA=BINARY ? AND s.TABLE_NAME=? AND BINARY s.TABLE_NAME=BINARY ?
      AND (s.COLUMN_NAME IS NULL OR c.COLUMN_NAME IS NOT NULL)
    ORDER BY BINARY s.INDEX_NAME,s.SEQ_IN_INDEX LIMIT ? OFFSET ?";
const RELATIONSHIPS: &str = "SELECT CAST(k.CONSTRAINT_NAME AS BINARY), CAST(k.TABLE_NAME AS BINARY),
        CAST(k.COLUMN_NAME AS BINARY), CAST(k.REFERENCED_TABLE_NAME AS BINARY),
        CAST(k.REFERENCED_COLUMN_NAME AS BINARY), k.ORDINAL_POSITION
    FROM information_schema.KEY_COLUMN_USAGE k
    JOIN information_schema.COLUMNS a ON BINARY a.TABLE_SCHEMA=BINARY k.TABLE_SCHEMA
        AND BINARY a.TABLE_NAME=BINARY k.TABLE_NAME AND BINARY a.COLUMN_NAME=BINARY k.COLUMN_NAME
    JOIN information_schema.COLUMNS b ON BINARY b.TABLE_SCHEMA=BINARY k.REFERENCED_TABLE_SCHEMA
        AND BINARY b.TABLE_NAME=BINARY k.REFERENCED_TABLE_NAME AND BINARY b.COLUMN_NAME=BINARY k.REFERENCED_COLUMN_NAME
    WHERE k.TABLE_SCHEMA=? AND BINARY k.TABLE_SCHEMA=BINARY ?
      AND BINARY k.TABLE_SCHEMA=BINARY k.REFERENCED_TABLE_SCHEMA
      AND ((k.TABLE_NAME=? AND BINARY k.TABLE_NAME=BINARY ?)
        OR (k.REFERENCED_TABLE_NAME=? AND BINARY k.REFERENCED_TABLE_NAME=BINARY ?))
      AND (?=0 OR (JSON_CONTAINS(?,JSON_QUOTE(k.TABLE_NAME), '$')=1
        AND JSON_CONTAINS(?,JSON_QUOTE(k.REFERENCED_TABLE_NAME), '$')=1))
    ORDER BY BINARY k.TABLE_NAME,BINARY k.CONSTRAINT_NAME,k.ORDINAL_POSITION LIMIT ? OFFSET ?";
const STATISTICS: &str =
    "SELECT CAST(CAST(TABLE_ROWS AS CHAR) AS BINARY),CAST(CAST(DATA_LENGTH AS CHAR) AS BINARY),
        CAST(CAST(INDEX_LENGTH AS CHAR) AS BINARY),CAST(CAST(DATA_FREE AS CHAR) AS BINARY)
    FROM information_schema.TABLES WHERE TABLE_SCHEMA=? AND BINARY TABLE_SCHEMA=BINARY ?
    AND TABLE_NAME=? AND BINARY TABLE_NAME=BINARY ? AND TABLE_TYPE='BASE TABLE' LIMIT 1";
const INDEX_USAGE: &str = "SELECT CAST(INDEX_NAME AS BINARY),CAST(CAST(COUNT_READ AS CHAR) AS BINARY),
        CAST(CAST(COUNT_WRITE AS CHAR) AS BINARY)
    FROM performance_schema.table_io_waits_summary_by_index_usage
    WHERE OBJECT_SCHEMA=? AND BINARY OBJECT_SCHEMA=BINARY ? AND OBJECT_NAME=? AND BINARY OBJECT_NAME=BINARY ?
      AND INDEX_NAME IS NOT NULL ORDER BY BINARY INDEX_NAME LIMIT 201";
const ACTIVITY: &str = "SELECT CAST(p.COMMAND AS BINARY),CAST(CAST(p.TIME AS CHAR) AS BINARY)
    FROM information_schema.PROCESSLIST p
    WHERE p.ID=? AND BINARY p.DB=BINARY ? AND p.COMMAND NOT IN ('Sleep','Daemon') LIMIT 1";
const MYSQL_LOCKS: &str = "SELECT COUNT(*) FROM performance_schema.data_lock_waits w
    JOIN performance_schema.data_locks l
      ON l.ENGINE=w.ENGINE AND l.ENGINE_LOCK_ID=w.REQUESTING_ENGINE_LOCK_ID
    WHERE BINARY l.OBJECT_SCHEMA=BINARY ? AND l.ENGINE='INNODB'";
const MARIA_LOCKS: &str = "SELECT COUNT(*) FROM information_schema.INNODB_LOCK_WAITS w
    JOIN information_schema.INNODB_LOCKS l ON l.LOCK_ID=w.REQUESTED_LOCK_ID
    WHERE LEFT(BINARY l.LOCK_TABLE,OCTET_LENGTH(?))=BINARY ?";
const DATABASES: &str = "SELECT CAST(SCHEMA_NAME AS BINARY) FROM information_schema.SCHEMATA
    WHERE (? IS NULL OR BINARY SCHEMA_NAME=BINARY ?) ORDER BY BINARY SCHEMA_NAME LIMIT 1025";

/// Private native proof of the account, enabled roles and server reached at
/// admission. The unique server identifier and thread are never disclosed.
#[derive(Clone, PartialEq, Eq)]
pub struct CatalogAuthority {
    account: String,
    roles: Option<String>,
    database: Option<String>,
    server: String,
    thread: u32,
}

impl CatalogAuthority {
    pub fn account(&self) -> &str {
        &self.account
    }

    pub fn active_roles(&self) -> Option<&str> {
        self.roles.as_deref().filter(|role| *role != "NONE")
    }

    pub fn same_reader(&self, other: &Self) -> bool {
        self.database == other.database && self.same_server_reader(other)
    }

    /// The native server marker excludes the transient connection thread.
    pub fn server_marker(&self) -> &str {
        &self.server
    }

    pub fn same_server_reader(&self, other: &Self) -> bool {
        self.account == other.account && self.roles == other.roles && self.server == other.server
    }
}

pub(crate) async fn observe_authority(
    conn: &mut Conn,
    report: &Report,
) -> Result<Option<CatalogAuthority>, Error> {
    let query = match report.family {
        Some(Family::Mysql) => {
            "SELECT CURRENT_USER(),CAST(CURRENT_ROLE() AS CHAR),DATABASE(),@@global.server_uuid,CONNECTION_ID()"
        }
        Some(Family::Mariadb) => {
            "SELECT CURRENT_USER(),CAST(CURRENT_ROLE() AS CHAR),DATABASE(),@@global.server_uid,CONNECTION_ID()"
        }
        None => return Ok(None),
    };
    type Observed = (String, Option<String>, Option<String>, Option<String>, u32);
    let row = tokio::time::timeout(IO_TIMEOUT, conn.query_first::<Observed, _>(query))
        .await
        .map_err(|_| Error::new(Failure::Connection))?;
    let Some((account, roles, checked_db, Some(server), thread)) = (match row {
        Ok(row) => row,
        // Servers predating MariaDB's server_uid can still open a manual session.
        // Guided catalog operations require a native server identity.
        Err(mysql_async::Error::Server(error)) if error.code == 1193 => return Ok(None),
        Err(error) => return Err(Error::from_driver(error, Failure::Connection)),
    }) else {
        return Ok(None);
    };
    let safe = |value: &str, limit: usize| {
        !value.is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
    };
    if checked_db != report.database
        || thread != conn.id()
        || !safe(&account, 512)
        || !safe(&server, 128)
        || !account
            .rsplit_once('@')
            .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty())
        || roles.as_ref().is_some_and(|role| !safe(role, 2048))
    {
        return Ok(None);
    }
    Ok(Some(CatalogAuthority {
        account,
        roles,
        database: checked_db,
        server,
        thread,
    }))
}

impl MysqlConnection {
    pub async fn ai_catalog_databases(
        &mut self,
        exact: Option<&str>,
    ) -> Result<Vec<String>, CatalogError> {
        if exact.is_some_and(|name| !name_ok(name)) {
            return Err(CatalogFailure::Invalid.into());
        }
        self.catalog_rows(DATABASES, (exact, exact).into(), 1025)
            .await?
            .iter()
            .map(|row| string(row, 0, NAME_BYTES))
            .collect()
    }
    pub fn ai_catalog_authority(&self) -> Option<&CatalogAuthority> {
        self.catalog_authority.as_ref().filter(|_| self.usable)
    }

    pub async fn confirm_ai_catalog_authority(
        &mut self,
        expected: &CatalogAuthority,
    ) -> Result<(), CatalogError> {
        if self.ai_catalog_authority() != Some(expected) {
            return Err(CatalogFailure::Gone.into());
        }
        self.usable = false;
        let observed = observe_authority(&mut self.conn, &self.report)
            .await
            .map_err(|error| CatalogError {
                kind: CatalogFailure::Connection,
                code: error.code,
                sqlstate: error.sqlstate,
            })?;
        if observed.as_ref() != Some(expected) {
            return Err(CatalogFailure::Gone.into());
        }
        self.usable = true;
        Ok(())
    }

    pub async fn start_ai_catalog_read(&mut self) -> Result<(), CatalogError> {
        self.ai_database()?;
        if !self.usable {
            return Err(CatalogFailure::Connection.into());
        }
        self.usable = false;
        let result = tokio::time::timeout(
            crate::IO_TIMEOUT,
            self.conn.query_drop("START TRANSACTION READ ONLY"),
        )
        .await
        .map_err(|_| CatalogFailure::Timeout)?
        .map_err(CatalogError::driver);
        self.usable = result.is_ok();
        result
    }

    fn ai_database(&self) -> Result<&str, CatalogError> {
        self.report
            .database
            .as_deref()
            .filter(|name| {
                name_ok(name)
                    && !["mysql", "sys", "information_schema", "performance_schema"]
                        .iter()
                        .any(|system| name.eq_ignore_ascii_case(system))
            })
            .ok_or_else(|| CatalogFailure::DatabaseRequired.into())
    }

    fn ai_object_params(&self, name: &str) -> Result<Params, CatalogError> {
        let db = self.ai_database()?;
        if !name_ok(name) {
            return Err(CatalogFailure::Invalid.into());
        }
        Ok((db, db, name, name).into())
    }

    pub async fn ai_catalog_object(
        &mut self,
        name: &str,
    ) -> Result<Option<CatalogObject>, CatalogError> {
        let rows = self
            .catalog_rows(OBJECT, self.ai_object_params(name)?, 1)
            .await?;
        rows.first()
            .map(|row| {
                Ok(CatalogObject {
                    name: string(row, 0, NAME_BYTES)?,
                    object_type: string(row, 1, NAME_BYTES)?,
                    engine: optional_string(row, 2)?,
                })
            })
            .transpose()
    }

    pub async fn ai_catalog_indexes(&mut self, name: &str) -> Result<Vec<Value>, CatalogError> {
        let items = self.ai_index_window(name, 0, 201).await?;
        check_item_budget(items)
    }

    pub async fn ai_catalog_index_page(
        &mut self,
        name: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Value>, CatalogError> {
        self.ai_index_window(name, offset, checked_limit(limit, offset)?)
            .await
    }

    async fn ai_index_window(
        &mut self,
        name: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Value>, CatalogError> {
        let db = self.ai_database()?;
        if !name_ok(name) {
            return Err(CatalogFailure::Invalid.into());
        }
        let rows = self
            .catalog_rows(INDEXES, (db, db, name, name, limit, offset).into(), limit)
            .await?;
        rows.iter().map(|row| Ok(json!({
            "name": string(row, 0, NAME_BYTES)?,
            "position": row.get_opt::<u32, _>(1).and_then(Result::ok).ok_or(CatalogFailure::Unavailable)?,
            "column": optional_string(row, 2)?,
            "method": string(row, 3, NAME_BYTES)?,
            "direction": optional_string(row, 4)?,
            "prefixLength": row.get_opt::<Option<u32>, _>(5).and_then(Result::ok).ok_or(CatalogFailure::Unavailable)?,
            "unique": row.get_opt::<u8, _>(6).and_then(Result::ok).ok_or(CatalogFailure::Unavailable)? == 0,
        }))).collect()
    }

    pub async fn ai_catalog_relationships(
        &mut self,
        name: &str,
    ) -> Result<Vec<Value>, CatalogError> {
        let items = self.ai_relationship_window(name, None, 0, 201).await?;
        check_item_budget(items)
    }

    pub async fn ai_catalog_relationship_page(
        &mut self,
        name: &str,
        allowed: Option<&[String]>,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Value>, CatalogError> {
        self.ai_relationship_window(name, allowed, offset, checked_limit(limit, offset)?)
            .await
    }

    async fn ai_relationship_window(
        &mut self,
        name: &str,
        allowed: Option<&[String]>,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Value>, CatalogError> {
        let db = self.ai_database()?.to_owned();
        if !name_ok(name)
            || allowed
                .is_some_and(|names| names.len() > 128 || names.iter().any(|name| !name_ok(name)))
        {
            return Err(CatalogFailure::Invalid.into());
        }
        let selected = serde_json::to_string(allowed.unwrap_or_default())
            .map_err(|_| CatalogFailure::Invalid)?;
        let rows = self
            .catalog_rows(
                RELATIONSHIPS,
                (
                    db.as_str(),
                    db.as_str(),
                    name,
                    name,
                    name,
                    name,
                    u8::from(allowed.is_some()),
                    selected.as_str(),
                    selected.as_str(),
                    limit,
                    offset,
                )
                    .into(),
                limit,
            )
            .await?;
        rows.iter().map(|row| Ok(json!({
            "name": string(row, 0, NAME_BYTES)?,
            "from": {"schema":db, "name":string(row, 1, NAME_BYTES)?, "kind":"table"},
            "fromColumn": string(row, 2, NAME_BYTES)?,
            "to": {"schema":db, "name":string(row, 3, NAME_BYTES)?, "kind":"table"},
            "toColumn": string(row, 4, NAME_BYTES)?,
            "position": row.get_opt::<u32, _>(5).and_then(Result::ok).ok_or(CatalogFailure::Unavailable)?,
        }))).collect()
    }

    pub async fn ai_catalog_statistics(&mut self, name: &str) -> Result<Value, CatalogError> {
        let rows = self
            .catalog_rows(STATISTICS, self.ai_object_params(name)?, 1)
            .await?;
        let row = rows.first().ok_or(CatalogFailure::Gone)?;
        Ok(json!({
            "source": "information_schema.tables",
            "estimatedRows": optional_string(row, 0)?,
            "dataBytes": optional_string(row, 1)?,
            "indexBytes": optional_string(row, 2)?,
            "freeBytes": optional_string(row, 3)?,
        }))
    }

    pub async fn ai_catalog_index_usage(&mut self, name: &str) -> Result<Vec<Value>, CatalogError> {
        let rows = self
            .catalog_rows(INDEX_USAGE, self.ai_object_params(name)?, 201)
            .await?;
        check_size(&rows)?;
        if rows.is_empty() {
            return Err(CatalogFailure::Unavailable.into());
        }
        rows.iter()
            .map(|row| {
                Ok(json!({
                    "name": string(row, 0, NAME_BYTES)?,
                    "reads": string(row, 1, NAME_BYTES)?,
                    "writes": string(row, 2, NAME_BYTES)?,
                }))
            })
            .collect()
    }

    /// Observe one previously admitted app socket, never a username match. The
    /// host must revalidate that live socket after the observation to fence ID reuse.
    pub async fn ai_catalog_activity(
        &mut self,
        original: &CatalogAuthority,
    ) -> Result<Vec<Value>, CatalogError> {
        if !self
            .ai_catalog_authority()
            .is_some_and(|current| current.same_reader(original))
            || self.conn.id() == original.thread
        {
            return Err(CatalogFailure::Gone.into());
        }
        let rows = self
            .catalog_rows(ACTIVITY, (original.thread, self.ai_database()?).into(), 1)
            .await?;
        rows.iter()
            .map(|row| {
                Ok(json!({
                    "command": string(row, 0, NAME_BYTES)?,
                    "elapsedSeconds": string(row, 1, NAME_BYTES)?,
                }))
            })
            .collect()
    }

    /// Database-wide aggregate from the native row-lock wait source. No thread
    /// identifiers, statements, account details, lock keys, or row values cross it.
    pub async fn ai_catalog_lock_waits(&mut self) -> Result<Value, CatalogError> {
        let db = self.ai_database()?;
        let (query, params, source) = match self.report.family {
            Some(Family::Mysql) => (
                MYSQL_LOCKS,
                (db,).into(),
                "performance_schema.data_lock_waits",
            ),
            Some(Family::Mariadb) => {
                // MariaDB reports an escaped, qualified identifier in LOCK_TABLE.
                let prefix = format!("`{}`.", db.replace('`', "``"));
                (
                    MARIA_LOCKS,
                    (prefix.as_str(), prefix.as_str()).into(),
                    "information_schema.innodb_lock_waits",
                )
            }
            None => return Err(CatalogFailure::Unavailable.into()),
        };
        if self.report.family == Some(Family::Mysql) {
            let enabled = self
                .catalog_rows("SELECT @@performance_schema", Params::Empty, 1)
                .await?;
            if enabled
                .first()
                .and_then(|row| row.get_opt::<u8, _>(0))
                .and_then(Result::ok)
                != Some(1)
            {
                return Err(CatalogFailure::Unavailable.into());
            }
        }
        let rows = self.catalog_rows(query, params, 1).await?;
        let count = rows
            .first()
            .and_then(|row| row.get_opt::<u64, _>(0))
            .and_then(Result::ok)
            .ok_or(CatalogFailure::Unavailable)?;
        Ok(json!({"source":source,"scope":"selected_database","waitEdges":count.to_string()}))
    }
}

fn check_size(rows: &[mysql_async::Row]) -> Result<(), CatalogError> {
    if rows.len() > 200 {
        Err(CatalogFailure::Limit.into())
    } else {
        Ok(())
    }
}

fn checked_limit(limit: usize, offset: usize) -> Result<usize, CatalogError> {
    if !(1..=26).contains(&limit) || offset > 1600 {
        return Err(CatalogFailure::Invalid.into());
    }
    Ok(limit)
}

fn check_item_budget(items: Vec<Value>) -> Result<Vec<Value>, CatalogError> {
    if items.len() > 200 {
        Err(CatalogFailure::Limit.into())
    } else {
        Ok(items)
    }
}

#[cfg(test)]
mod authority_tests {
    use super::CatalogAuthority;

    #[test]
    fn dedicated_reader_requires_the_same_native_server_account_roles_and_database() {
        let original = CatalogAuthority {
            account: "reader@localhost".into(),
            roles: Some("reporting".into()),
            database: Some("sample".into()),
            server: "reviewed-server".into(),
            thread: 11,
        };
        let mut dedicated = original.clone();
        dedicated.thread = 12;
        assert!(dedicated.same_reader(&original));
        for incompatible in [
            CatalogAuthority {
                server: "another-server".into(),
                ..dedicated.clone()
            },
            CatalogAuthority {
                account: "reader@%".into(),
                ..dedicated.clone()
            },
            CatalogAuthority {
                roles: None,
                ..dedicated.clone()
            },
            CatalogAuthority {
                database: Some("other".into()),
                ..dedicated
            },
        ] {
            assert!(!incompatible.same_reader(&original));
        }
    }
}
