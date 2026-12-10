use super::{CatalogError, CatalogFailure, MysqlConnection, optional_string, ordinal, string};
use crate::Family;
use datastratum_core::{
    DIAGRAM_MAX_COLUMNS, DIAGRAM_MAX_OBJECTS, DIAGRAM_MAX_PAIRS, DiagramCatalog,
    DiagramCatalogError, DiagramColumn, DiagramEngine, DiagramForeignKeyEnforcement,
    DiagramObjectRef, DiagramPage, DiagramPair, DiagramRelationship, LiveDiagram,
};

impl From<DiagramCatalogError> for CatalogError {
    fn from(error: DiagramCatalogError) -> Self {
        match error {
            DiagramCatalogError::Limit => CatalogFailure::Limit,
            DiagramCatalogError::Changed => CatalogFailure::Gone,
        }
        .into()
    }
}

macro_rules! with_tables {
    ($read:literal) => {
        concat!("WITH focus AS (
            SELECT TABLE_SCHEMA,TABLE_NAME FROM information_schema.TABLES
            WHERE TABLE_SCHEMA=? AND BINARY TABLE_NAME=BINARY ?
              AND TABLE_TYPE IN ('BASE TABLE','SYSTEM VERSIONED')
        ), selected AS (
            SELECT t.TABLE_SCHEMA, t.TABLE_NAME
            FROM information_schema.TABLES t
            WHERE t.TABLE_SCHEMA=? AND BINARY t.TABLE_SCHEMA=BINARY ?
              AND t.TABLE_TYPE IN ('BASE TABLE','SYSTEM VERSIONED')
              AND BINARY t.TABLE_NAME>BINARY ?
              AND LOCATE(LOWER(?),LOWER(CONCAT(t.TABLE_SCHEMA,'.',t.TABLE_NAME)))>0
              AND (? IS NULL OR (BINARY t.TABLE_SCHEMA=BINARY ? AND BINARY t.TABLE_NAME=BINARY ?))
              AND (? IS NULL OR EXISTS (
                  SELECT 1 FROM focus f WHERE BINARY f.TABLE_SCHEMA=BINARY t.TABLE_SCHEMA AND (
                      BINARY f.TABLE_NAME=BINARY t.TABLE_NAME OR EXISTS (
                          SELECT 1 FROM information_schema.KEY_COLUMN_USAGE k
                          WHERE k.TABLE_SCHEMA=t.TABLE_SCHEMA AND BINARY k.TABLE_SCHEMA=BINARY t.TABLE_SCHEMA
                            AND BINARY k.REFERENCED_TABLE_SCHEMA=BINARY t.TABLE_SCHEMA
                            AND ((BINARY k.TABLE_NAME=BINARY f.TABLE_NAME AND BINARY k.REFERENCED_TABLE_NAME=BINARY t.TABLE_NAME)
                              OR (BINARY k.TABLE_NAME=BINARY t.TABLE_NAME AND BINARY k.REFERENCED_TABLE_NAME=BINARY f.TABLE_NAME))
                      )
                  )
              ))
            ORDER BY BINARY t.TABLE_NAME LIMIT ?
        ) ", $read)
    };
}

const TABLES: &str = with_tables!(
    "SELECT CAST(TABLE_NAME AS BINARY) FROM selected
    ORDER BY BINARY TABLE_NAME"
);

const COLUMNS: &str = with_tables!("SELECT CAST(t.TABLE_NAME AS BINARY),
    CAST(c.COLUMN_NAME AS BINARY),
    CASE WHEN OCTET_LENGTH(c.COLUMN_TYPE)<=4096 THEN CAST(c.COLUMN_TYPE AS BINARY) END,
    CAST(c.IS_NULLABLE AS BINARY), pk.SEQ_IN_INDEX
    FROM selected t
    JOIN information_schema.COLUMNS c ON c.TABLE_SCHEMA=t.TABLE_SCHEMA AND c.TABLE_NAME=t.TABLE_NAME
      AND BINARY c.TABLE_SCHEMA=BINARY t.TABLE_SCHEMA AND BINARY c.TABLE_NAME=BINARY t.TABLE_NAME
    LEFT JOIN information_schema.STATISTICS pk ON pk.TABLE_SCHEMA=c.TABLE_SCHEMA AND pk.TABLE_NAME=c.TABLE_NAME
      AND BINARY pk.TABLE_SCHEMA=BINARY c.TABLE_SCHEMA AND BINARY pk.TABLE_NAME=BINARY c.TABLE_NAME
      AND BINARY pk.COLUMN_NAME=BINARY c.COLUMN_NAME AND pk.INDEX_NAME='PRIMARY' AND pk.NON_UNIQUE=0
    ORDER BY BINARY t.TABLE_NAME,c.ORDINAL_POSITION LIMIT ?");

const KEYS: &str = with_tables!("SELECT CAST(t.TABLE_NAME AS BINARY),CAST(k.CONSTRAINT_NAME AS BINARY),
    CAST(r.TABLE_SCHEMA AS BINARY),CAST(r.TABLE_NAME AS BINARY),CAST(k.COLUMN_NAME AS BINARY),
    CASE WHEN rc.COLUMN_NAME IS NOT NULL THEN CAST(k.REFERENCED_COLUMN_NAME AS BINARY) END,
    CAST(rules.UPDATE_RULE AS BINARY),CAST(rules.DELETE_RULE AS BINARY), CAST(IF(@@SESSION.foreign_key_checks,'ON','OFF') AS BINARY)
    FROM selected t
    JOIN information_schema.KEY_COLUMN_USAGE k ON k.TABLE_SCHEMA=t.TABLE_SCHEMA AND k.TABLE_NAME=t.TABLE_NAME
      AND BINARY k.TABLE_SCHEMA=BINARY t.TABLE_SCHEMA AND BINARY k.TABLE_NAME=BINARY t.TABLE_NAME
    LEFT JOIN information_schema.TABLES r ON r.TABLE_SCHEMA=k.REFERENCED_TABLE_SCHEMA AND r.TABLE_NAME=k.REFERENCED_TABLE_NAME
      AND BINARY r.TABLE_SCHEMA=BINARY k.REFERENCED_TABLE_SCHEMA AND BINARY r.TABLE_NAME=BINARY k.REFERENCED_TABLE_NAME
    LEFT JOIN information_schema.COLUMNS rc ON rc.TABLE_SCHEMA=r.TABLE_SCHEMA AND rc.TABLE_NAME=r.TABLE_NAME
      AND BINARY rc.TABLE_SCHEMA=BINARY r.TABLE_SCHEMA AND BINARY rc.TABLE_NAME=BINARY r.TABLE_NAME
      AND BINARY rc.COLUMN_NAME=BINARY k.REFERENCED_COLUMN_NAME
    LEFT JOIN information_schema.REFERENTIAL_CONSTRAINTS rules ON rules.CONSTRAINT_SCHEMA=k.CONSTRAINT_SCHEMA
      AND BINARY rules.CONSTRAINT_SCHEMA=BINARY k.CONSTRAINT_SCHEMA AND BINARY rules.TABLE_NAME=BINARY k.TABLE_NAME
      AND BINARY rules.CONSTRAINT_NAME=BINARY k.CONSTRAINT_NAME
    WHERE k.REFERENCED_TABLE_NAME IS NOT NULL
    ORDER BY BINARY t.TABLE_NAME,BINARY k.CONSTRAINT_NAME,k.ORDINAL_POSITION LIMIT ?");

impl MysqlConnection {
    pub async fn live_diagram(&mut self, page: &DiagramPage) -> Result<LiveDiagram, CatalogError> {
        let database = self
            .report
            .database
            .clone()
            .ok_or(CatalogFailure::DatabaseRequired)?;
        let engine = match self.report.family {
            Some(Family::Mysql) => DiagramEngine::Mysql,
            Some(Family::Mariadb) => DiagramEngine::Mariadb,
            None => return Err(CatalogFailure::Unavailable.into()),
        };
        let after = page.after.as_ref().map_or("", |table| table.name.as_str());
        let direct = page.exact.as_ref().map(|table| table.schema.as_str());
        let name = page.exact.as_ref().map(|table| table.name.as_str());
        let related_schema = page.related_to.as_ref().map(|table| table.schema.as_str());
        let related_name = page.related_to.as_ref().map(|table| table.name.as_str());
        let page_size = DIAGRAM_MAX_OBJECTS as u64;
        let max_bytes = 4 * 1024 * 1024;
        let mut catalog = DiagramCatalog::new(engine, database.clone());
        let tables = self
            .catalog_rows(
                TABLES,
                (
                    related_schema,
                    related_name,
                    &database,
                    &database,
                    after,
                    &page.search,
                    direct,
                    direct,
                    name,
                    related_schema,
                    page_size + 1,
                )
                    .into(),
                DIAGRAM_MAX_OBJECTS + 1,
            )
            .await?;
        let more = tables.len() > DIAGRAM_MAX_OBJECTS;
        let mut last = None;
        for row in tables.iter().take(DIAGRAM_MAX_OBJECTS) {
            let table = DiagramObjectRef::new(&database, string(row, 0, 256)?);
            catalog.table(table.clone())?;
            last = Some(table);
        }
        if page.names_only == Some(true) {
            let mut diagram = catalog.finish();
            diagram.next_after = last.filter(|_| more);
            return Ok(diagram);
        }
        for row in &self
            .catalog_rows_bounded(
                COLUMNS,
                (
                    related_schema,
                    related_name,
                    &database,
                    &database,
                    after,
                    &page.search,
                    direct,
                    direct,
                    name,
                    related_schema,
                    page_size,
                    DIAGRAM_MAX_COLUMNS as u64 + 1,
                )
                    .into(),
                DIAGRAM_MAX_COLUMNS + 1,
                max_bytes,
            )
            .await?
        {
            let table = DiagramObjectRef::new(&database, string(row, 0, 256)?);
            if row.as_ref(2) == Some(&mysql_async::Value::NULL) {
                return Err(CatalogFailure::Limit.into());
            }
            catalog.column(
                &table,
                DiagramColumn {
                    name: string(row, 1, 256)?,
                    native_type: string(row, 2, 4096)?,
                    nullable: Some(string(row, 3, 3)? == "YES"),
                    primary_key_position: ordinal(row, 4)?,
                },
            )?;
        }
        for row in &self
            .catalog_rows_bounded(
                KEYS,
                (
                    related_schema,
                    related_name,
                    &database,
                    &database,
                    after,
                    &page.search,
                    direct,
                    direct,
                    name,
                    related_schema,
                    page_size,
                    DIAGRAM_MAX_PAIRS as u64 + 1,
                )
                    .into(),
                DIAGRAM_MAX_PAIRS + 1,
                max_bytes,
            )
            .await?
        {
            let target = optional_string(row, 2)?
                .zip(optional_string(row, 3)?)
                .map(|(schema, name)| DiagramObjectRef::new(schema, name));
            catalog.foreign_key(
                DiagramRelationship {
                    source: DiagramObjectRef::new(&database, string(row, 0, 256)?),
                    name: string(row, 1, 256)?,
                    target,
                    pairs: Vec::new(),
                    on_update: optional_string(row, 6)?,
                    on_delete: optional_string(row, 7)?,
                    enforcement: if string(row, 8, 3)? == "ON" {
                        DiagramForeignKeyEnforcement::Enforced
                    } else {
                        DiagramForeignKeyEnforcement::Disabled
                    },
                    native_id: None,
                    advanced: false,
                },
                DiagramPair {
                    source: optional_string(row, 4)?,
                    target: optional_string(row, 5)?,
                },
            )?;
        }
        let mut diagram = catalog.finish();
        if more {
            diagram.next_after = last;
        }
        Ok(diagram)
    }
}
