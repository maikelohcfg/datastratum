use super::{CatalogObject, Error, Kind, Row, Session, Value, metadata_literal, number, text};
use serde_json::{Value as Json, json};

const BIN: &str = "Latin1_General_100_BIN2";

fn object_query(
    schema: &str,
    exact: Option<&str>,
    search: &str,
    after: Option<&str>,
    limit: u16,
) -> Result<String, Error> {
    if !(1..=26).contains(&limit)
        || ["sys", "INFORMATION_SCHEMA"]
            .iter()
            .any(|name| schema.eq_ignore_ascii_case(name))
    {
        return Err(Error::new(Kind::Invalid));
    }
    let schema = metadata_literal(schema)?;
    let mut filter = String::new();
    if let Some(exact) = exact {
        let name = metadata_literal(exact)?;
        filter.push_str(&format!(
            " AND o.name COLLATE {BIN}={name} AND DATALENGTH(o.name)=DATALENGTH({name})"
        ));
    }
    if !search.is_empty() {
        let search = metadata_literal(search)?;
        filter.push_str(&format!(" AND CHARINDEX(LOWER({search}),LOWER(o.name))>0"));
    }
    if let Some(after) = after {
        let after = metadata_literal(after)?;
        filter.push_str(&format!(
            " AND (o.name COLLATE {BIN}>{after} OR (o.name COLLATE {BIN}={after} AND DATALENGTH(o.name)>DATALENGTH({after})))"
        ));
    }
    Ok(format!(
        "SELECT TOP ({limit}) CONVERT(int,o.object_id),s.name,o.name,
         CONVERT(nvarchar(16),CASE o.type WHEN 'U' THEN 'table' ELSE 'view' END)
         FROM sys.objects o JOIN sys.schemas s ON s.schema_id=o.schema_id
         WHERE o.type IN ('U','V') AND o.is_ms_shipped=0
           AND s.name COLLATE {BIN}={schema} AND DATALENGTH(s.name)=DATALENGTH({schema})
           {filter} ORDER BY o.name COLLATE {BIN},DATALENGTH(o.name),o.object_id"
    ))
}

impl Session {
    pub async fn ai_catalog_objects(
        &mut self,
        schema: &str,
        exact: Option<&str>,
        search: &str,
        after: Option<&str>,
        limit: u16,
    ) -> Result<Vec<CatalogObject>, Error> {
        let query = object_query(schema, exact, search, after, limit)?;
        self.catalog_rows(&query, usize::from(limit))
            .await?
            .iter()
            .map(|row| {
                Ok(CatalogObject {
                    id: number(row, 0)?,
                    schema: text(row, 1)?,
                    name: text(row, 2)?,
                    kind: text(row, 3)?,
                })
            })
            .collect()
    }

    pub async fn ai_catalog_indexes(&mut self, object: i32) -> Result<Vec<Json>, Error> {
        let query = format!("SELECT TOP (201) i.name,CONVERT(nvarchar(60),i.type_desc),i.is_unique,i.is_primary_key,
            i.is_disabled,i.has_filter,CONVERT(int,ic.index_column_id),c.name,ic.is_descending_key,ic.is_included_column
            FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id=i.object_id AND ic.index_id=i.index_id
            LEFT JOIN sys.columns c ON c.object_id=ic.object_id AND c.column_id=ic.column_id
            WHERE i.object_id={object} AND i.name IS NOT NULL AND i.is_hypothetical=0
            ORDER BY i.name COLLATE {BIN},ic.index_column_id");
        let rows = self.ai_definitions(&query).await?;
        rows.iter().map(|row| Ok(json!({
            "name":text(row,0)?, "method":text(row,1)?, "unique":boolean(row,2)?,
            "primary":boolean(row,3)?, "disabled":boolean(row,4)?, "partial":boolean(row,5)?,
            "position":number(row,6)?, "column":optional_text(row,7)?,
            "descending":boolean(row,8)?, "included":boolean(row,9)?,
        }))).collect()
    }

    pub async fn ai_catalog_relationships(&mut self, object: i32) -> Result<Vec<Json>, Error> {
        let query = format!("SELECT TOP (201) f.name,ss.name,s.name,sc.name,ts.name,t.name,tc.name,
            CONVERT(int,fc.constraint_column_id),f.is_disabled,f.is_not_trusted
            FROM sys.foreign_keys f JOIN sys.foreign_key_columns fc ON fc.constraint_object_id=f.object_id
            JOIN sys.tables s ON s.object_id=fc.parent_object_id JOIN sys.schemas ss ON ss.schema_id=s.schema_id
            JOIN sys.tables t ON t.object_id=fc.referenced_object_id JOIN sys.schemas ts ON ts.schema_id=t.schema_id
            JOIN sys.columns sc ON sc.object_id=s.object_id AND sc.column_id=fc.parent_column_id
            JOIN sys.columns tc ON tc.object_id=t.object_id AND tc.column_id=fc.referenced_column_id
            WHERE (s.object_id={object} OR t.object_id={object}) AND s.is_ms_shipped=0 AND t.is_ms_shipped=0
            ORDER BY s.object_id,f.object_id,fc.constraint_column_id");
        let rows = self.ai_definitions(&query).await?;
        rows.iter().map(|row| Ok(json!({
            "name":text(row,0)?,
            "from":{"schema":text(row,1)?, "name":text(row,2)?, "kind":"table"},
            "fromColumn":text(row,3)?,
            "to":{"schema":text(row,4)?, "name":text(row,5)?, "kind":"table"},
            "toColumn":text(row,6)?,
            "position":number(row,7)?, "enabled":!boolean(row,8)?, "trusted":!boolean(row,9)?,
        }))).collect()
    }

    pub async fn ai_catalog_statistics(&mut self, object: i32) -> Result<Json, Error> {
        let query = format!("SELECT CONVERT(nvarchar(32),SUM(CASE WHEN index_id IN (0,1) THEN row_count END)),
                CONVERT(nvarchar(32),SUM(used_page_count)),CONVERT(nvarchar(32),SUM(reserved_page_count))
            FROM sys.dm_db_partition_stats WHERE object_id={object}");
        let rows = self.catalog_rows(&query, 1).await?;
        let row = rows.first().ok_or_else(|| Error::new(Kind::Invalid))?;
        let estimate = optional_text(row, 0)?.ok_or_else(|| Error::new(Kind::Invalid))?;
        Ok(json!({
            "source":"sys.dm_db_partition_stats", "estimatedRows":estimate,
            "usedPages":optional_text(row,1)?, "reservedPages":optional_text(row,2)?,
        }))
    }

    pub async fn ai_catalog_index_usage(&mut self, object: i32) -> Result<Vec<Json>, Error> {
        let query = format!("SELECT TOP (201) i.name,CONVERT(nvarchar(32),s.user_seeks),
                CONVERT(nvarchar(32),s.user_scans),CONVERT(nvarchar(32),s.user_lookups),
                CONVERT(nvarchar(32),s.user_updates)
            FROM sys.dm_db_index_usage_stats s JOIN sys.indexes i ON i.object_id=s.object_id AND i.index_id=s.index_id
            WHERE s.database_id=DB_ID() AND s.object_id={object} AND i.name IS NOT NULL
            ORDER BY i.name COLLATE {BIN}");
        let rows = self.ai_definitions(&query).await?;
        rows.iter()
            .map(|row| {
                Ok(json!({
                    "name":text(row,0)?, "seeks":text(row,1)?, "scans":text(row,2)?,
                    "lookups":text(row,3)?, "updates":text(row,4)?,
                }))
            })
            .collect()
    }

    /// A bounded observation of the saved login's requests in this database, without SQL text.
    /// `None` means the observer cannot see other connections of the same login.
    pub async fn ai_catalog_activity(&mut self, locks: bool) -> Result<Option<Vec<Json>>, Error> {
        let permission = self
            .catalog_rows(
                "SELECT CONVERT(bit,CASE
                WHEN CONVERT(int,SERVERPROPERTY('EngineEdition'))=5 THEN 0
                WHEN CONVERT(int,SERVERPROPERTY('ProductMajorVersion'))>=16
                    THEN COALESCE(HAS_PERMS_BY_NAME(NULL,NULL,'VIEW SERVER PERFORMANCE STATE'),0)
                ELSE COALESCE(HAS_PERMS_BY_NAME(NULL,NULL,'VIEW SERVER STATE'),0) END)",
                1,
            )
            .await?;
        if !permission
            .first()
            .map(|row| boolean(row, 0))
            .transpose()?
            .unwrap_or(false)
        {
            return Ok(None);
        }
        let lock_filter = if locks {
            "AND r.wait_type LIKE 'LCK[_]M[_]%'"
        } else {
            ""
        };
        let query = format!(
            "SELECT TOP (26) r.status,r.wait_type,
                CONVERT(nvarchar(32),r.total_elapsed_time),
                CONVERT(bit,CASE WHEN r.blocking_session_id<>0 THEN 1 ELSE 0 END)
            FROM sys.dm_exec_requests r JOIN sys.dm_exec_sessions s ON s.session_id=r.session_id
            JOIN sys.dm_exec_sessions self_session ON self_session.session_id=@@SPID
            WHERE r.database_id=DB_ID() AND r.session_id<>@@SPID AND s.is_user_process=1
              AND s.original_security_id=self_session.original_security_id
              AND s.original_login_name COLLATE {BIN}=self_session.original_login_name COLLATE {BIN}
              AND s.authenticating_database_id=self_session.authenticating_database_id {lock_filter}
            ORDER BY r.total_elapsed_time DESC,r.session_id"
        );
        let rows = self.catalog_rows(&query, 26).await?;
        rows.iter()
            .map(|row| {
                Ok(json!({
                    "state":text(row,0)?, "waitType":optional_text(row,1)?,
                    "elapsedMs":text(row,2)?, "blocked":boolean(row,3)?,
                }))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }

    async fn ai_definitions(&mut self, query: &str) -> Result<Vec<Row>, Error> {
        let rows = self.catalog_rows(query, 201).await?;
        if rows.len() > 200 {
            return Err(Error::new(Kind::Limit));
        }
        Ok(rows)
    }
}

fn boolean(row: &Row, position: usize) -> Result<bool, Error> {
    match row.get(position) {
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(Error::new(Kind::UnsupportedType)),
    }
}

fn optional_text(row: &Row, position: usize) -> Result<Option<String>, Error> {
    if row.get(position) == Some(&Value::Null) {
        Ok(None)
    } else {
        text(row, position).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_query_accepts_list_and_exact_requests_without_search_text() {
        let list = object_query("dbo", None, "", None, 13).unwrap();
        assert!(list.starts_with("SELECT TOP (13) "));
        assert!(!list.contains("CHARINDEX"));
        assert!(!list.contains("o.name COLLATE Latin1_General_100_BIN2="));

        let exact = object_query("dbo", Some("O'Reilly"), "", None, 1).unwrap();
        let name = "CONVERT(nvarchar(128),0x4F0027005200650069006C006C007900)";
        assert!(exact.contains(&format!("o.name COLLATE {BIN}={name}")));
        assert!(exact.contains(&format!("DATALENGTH(o.name)=DATALENGTH({name})")));
        assert!(!exact.contains("O'Reilly"));
        assert!(!exact.contains("CHARINDEX"));

        let search = object_query("dbo", None, "'λ", Some("O'Reilly"), 26).unwrap();
        assert!(
            search.contains("CHARINDEX(LOWER(CONVERT(nvarchar(128),0x2700BB03)),LOWER(o.name))>0")
        );
        assert!(search.contains(&format!("o.name COLLATE {BIN}>{name}")));
        assert!(object_query("dbo", None, "\0", None, 1).is_err());
        assert!(object_query("dbo", None, "", Some(""), 1).is_err());
        assert!(object_query("sys", None, "", None, 1).is_err());
    }
}
