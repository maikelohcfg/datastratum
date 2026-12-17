use super::{Error, FIELD_BYTES, Object, Page, Session, check_schema_size, object, page};
use crate::Access;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

impl Session {
    pub fn open_ai_catalog(&self) -> Result<Session, crate::Error> {
        self.status()?;
        Session::admit(self.loc.clone(), self.id, Access::ReadOnly)
    }

    pub fn ai_catalog_objects(
        &mut self,
        search: &str,
        exact: Option<&str>,
        after: Option<&str>,
    ) -> Result<Page<Object>, Error> {
        if search.len() > FIELD_BYTES
            || exact.is_some_and(|value| value.len() > FIELD_BYTES)
            || after.is_some_and(|value| value.len() > FIELD_BYTES)
        {
            return Err(Error::Limit);
        }
        self.catalog_read(None, |tx, version| {
            check_schema_size(tx)?;
            let mut stmt = tx.prepare(
                "SELECT name,type,ncol,wr,strict FROM temp.pragma_table_list
                WHERE schema='main' AND type IN ('table','view') AND name NOT GLOB 'sqlite_*'
                  AND (?2 IS NULL OR name=?2 COLLATE BINARY)
                  AND (?3 IS NULL OR name>?3 COLLATE BINARY)
                  AND instr(lower(name),lower(?1))>0 ORDER BY name COLLATE BINARY LIMIT 26",
            )?;
            page(
                stmt.query(params![search, exact, after])?,
                25,
                version,
                object,
            )
        })
    }

    pub fn ai_catalog_indexes(&mut self, name: &str, version: i32) -> Result<Vec<Value>, Error> {
        self.catalog_read(Some(version), |tx, _| {
            check_schema_size(tx)?;
            let mut stmt = tx.prepare(
                r#"SELECT il.name,il."unique",il.origin,il.partial,ix.seqno,ix.name,ix."desc",ix.coll
                    FROM temp.pragma_index_list(?1,'main') il
                    JOIN temp.pragma_index_xinfo(il.name,'main') ix WHERE ix.key=1
                    ORDER BY il.name COLLATE BINARY,ix.seqno LIMIT 201"#,
            )?;
            let rows = stmt.query_map([name], |row| Ok(json!({
                "name": row.get::<_, String>(0)?, "unique": row.get::<_, bool>(1)?,
                "origin": row.get::<_, String>(2)?, "partial": row.get::<_, bool>(3)?,
                "position": row.get::<_, u32>(4)? + 1, "column": row.get::<_, Option<String>>(5)?,
                "descending": row.get::<_, bool>(6)?, "collation": row.get::<_, String>(7)?,
            })))?.collect::<rusqlite::Result<Vec<_>>>()?;
            check_budget(rows)
        })
    }

    pub fn ai_catalog_relationships(
        &mut self,
        name: &str,
        version: i32,
    ) -> Result<Vec<Value>, Error> {
        self.catalog_read(Some(version), |tx, _| {
            check_schema_size(tx)?;
            let mut stmt = tx.prepare(
                r#"SELECT f.id, f.seq, target.name, f."from", f."to"
                    FROM temp.pragma_foreign_key_list(?1,'main') f
                    JOIN temp.pragma_table_list target ON target.schema='main'
                      AND target.type='table' AND target.name=f."table" COLLATE NOCASE
                      AND target.name NOT GLOB 'sqlite_*'
                    ORDER BY f.id,f.seq LIMIT 201"#,
            )?;
            let rows = stmt.query_map([name], |row| Ok(json!({
                "constraintId": row.get::<_, u32>(0)?, "position": row.get::<_, u32>(1)? + 1,
                "from":{"schema":"main", "name":name, "kind":"table"},
                "fromColumn":row.get::<_, String>(3)?,
                "to":{"schema":"main", "name":row.get::<_, String>(2)?, "kind":"table"},
                "toColumn":row.get::<_, Option<String>>(4)?,
            })))?.collect::<rusqlite::Result<Vec<_>>>()?;
            check_budget(rows)
        })
    }

    /// The approximate row count SQLite's planner recorded during ANALYZE.
    pub fn ai_catalog_statistics(&mut self, name: &str, version: i32) -> Result<Value, Error> {
        self.catalog_read(Some(version), |tx, _| {
            check_schema_size(tx)?;
            if !tx
                .prepare(
                    "SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='sqlite_stat1'",
                )?
                .exists([])?
            {
                return Err(Error::Unavailable(None));
            }
            let estimate: Option<String> = tx
                .query_row(
                    "SELECT substr(s.stat,1,32) FROM main.sqlite_stat1 s
                 LEFT JOIN temp.pragma_index_list(?1,'main') i ON i.name=s.idx COLLATE BINARY
                 WHERE s.tbl=?1 COLLATE BINARY AND (s.idx IS NULL OR i.partial=0)
                 ORDER BY (s.idx IS NOT NULL),s.idx COLLATE BINARY LIMIT 1",
                    [name],
                    |row| row.get(0),
                )
                .optional()?;
            let rows = estimate
                .as_deref()
                .and_then(|estimate| estimate.split_ascii_whitespace().next())
                .and_then(|part| part.parse::<u64>().ok())
                .ok_or(Error::Unavailable(None))?;
            Ok(json!({"source":"sqlite_stat1", "estimatedRows":rows.to_string()}))
        })
    }
}

fn check_budget(rows: Vec<Value>) -> Result<Vec<Value>, Error> {
    if rows.len() > 200 || serde_json::to_vec(&rows).map_err(|_| Error::Limit)?.len() > 64 * 1024 {
        return Err(Error::Limit);
    }
    Ok(rows)
}
