use super::{Error, Session, bounded_text, check_schema_size, column, object};
use datastratum_core::{
    DIAGRAM_MAX_OBJECTS, DiagramCatalog, DiagramCatalogError, DiagramColumn, DiagramEngine,
    DiagramForeignKeyEnforcement, DiagramObjectRef, DiagramPage, DiagramPair, DiagramRelationship,
    LiveDiagram,
};
use rusqlite::Connection;

impl From<DiagramCatalogError> for Error {
    fn from(error: DiagramCatalogError) -> Self {
        match error {
            DiagramCatalogError::Limit => Self::Limit,
            DiagramCatalogError::Changed => Self::SchemaChanged,
        }
    }
}

const TABLES: &str = "WITH visible AS (
    SELECT name,type,ncol,wr,strict FROM temp.pragma_table_list
    WHERE schema='main' AND type IN ('table','virtual') AND name NOT GLOB 'sqlite_*'
  ), focus AS (SELECT name FROM visible WHERE name=?6 COLLATE BINARY AND ?7='main')
    SELECT t.name,t.type,t.ncol,t.wr,t.strict FROM visible t
    WHERE t.name COLLATE BINARY > ?1 AND instr(lower('main.'||t.name),lower(?2)) > 0
    AND (?4 IS NULL OR (name=?4 COLLATE BINARY AND ?5='main'))
    AND (?6 IS NULL OR EXISTS (
        SELECT 1 FROM focus f WHERE t.name=f.name COLLATE BINARY
          OR EXISTS (SELECT 1 FROM temp.pragma_foreign_key_list(f.name,'main') k WHERE k.\"table\"=t.name COLLATE NOCASE)
          OR EXISTS (SELECT 1 FROM temp.pragma_foreign_key_list(t.name,'main') k WHERE k.\"table\"=f.name COLLATE NOCASE)
    ))
    ORDER BY t.name COLLATE BINARY LIMIT ?3";
const COLUMNS: &str = "SELECT cid,name,type,\"notnull\",pk,hidden
    FROM temp.pragma_table_xinfo(?1,'main') ORDER BY cid";
const KEYS: &str = "SELECT id,seq,\"table\",\"from\",\"to\",on_update,on_delete
    FROM temp.pragma_foreign_key_list(?1,'main') ORDER BY id,seq";

impl Session {
    pub fn live_diagram(
        &mut self,
        database: String,
        page: &DiagramPage,
    ) -> Result<LiveDiagram, Error> {
        self.catalog_read(None, |tx, _| read(tx, database, page))
    }
}

pub(crate) fn read(
    db: &Connection,
    database: String,
    page: &DiagramPage,
) -> Result<LiveDiagram, Error> {
    check_schema_size(db)?;
    let mut catalog = DiagramCatalog::new(DiagramEngine::Sqlite, database);
    let mut statement = db.prepare(TABLES)?;
    let after = page.after.as_ref().map_or("", |table| table.name.as_str());
    let exact = page.exact.as_ref();
    let related = page.related_to.as_ref();
    let mut rows = statement.query(rusqlite::params![
        after,
        page.search,
        DIAGRAM_MAX_OBJECTS as i64 + 1,
        exact.map(|table| &table.name),
        exact.map(|table| &table.schema),
        related.map(|table| &table.name),
        related.map(|table| &table.schema)
    ])?;
    let mut tables = Vec::new();
    let mut next_after = None;
    let mut text = 4 * 1024 * 1024;
    while let Some(row) = rows.next()? {
        if tables.len() == DIAGRAM_MAX_OBJECTS {
            next_after = tables.last().cloned();
            break;
        }
        let info = object(row, &mut text)?;
        let table = DiagramObjectRef::new("main", &info.name);
        catalog.table(table.clone())?;
        tables.push(table.clone());
        if page.names_only == Some(true) {
            continue;
        }
        let rowid_pk = !info.without_rowid
            && !db
                .prepare(
                    "SELECT 1 FROM temp.pragma_index_list(?1,'main') WHERE origin='pk' LIMIT 1",
                )?
                .exists([&info.name])?;
        let mut columns = db.prepare(COLUMNS)?;
        let mut native_columns = columns.query([&info.name])?;
        while let Some(row) = native_columns.next()? {
            let field = column(row, &mut text)?;
            let primary_key_position = (field.pk_position != 0).then_some(field.pk_position);
            let not_null = field.not_null
                || primary_key_position.is_some()
                    && (info.without_rowid || info.strict || rowid_pk);
            catalog.column(
                &table,
                DiagramColumn {
                    name: field.name,
                    native_type: field.declared_type,
                    nullable: Some(!not_null),
                    primary_key_position,
                },
            )?;
        }
    }
    if page.names_only == Some(true) {
        let mut diagram = catalog.finish();
        diagram.next_after = next_after;
        return Ok(diagram);
    }
    let mut keys = db.prepare(KEYS)?;
    let mut targets = db.prepare(
        "SELECT name FROM temp.pragma_table_list
        WHERE schema='main' AND type IN ('table','virtual') AND name=?1 COLLATE NOCASE",
    )?;
    let mut pk = db.prepare("SELECT name FROM temp.pragma_table_xinfo(?1,'main') WHERE pk=?2")?;
    for table in &tables {
        let mut rows = keys.query([&table.name])?;
        while let Some(row) = rows.next()? {
            let (id, sequence): (u32, u32) = (row.get(0)?, row.get(1)?);
            let target_name = bounded_text(row, 2, &mut text)?;
            let mut target_rows = targets.query([&target_name])?;
            let target_name = match target_rows.next()? {
                Some(row) => bounded_text(row, 0, &mut text)?,
                None => target_name,
            };
            let target = DiagramObjectRef::new("main", target_name);
            let source_column = bounded_text(row, 3, &mut text)?;
            // An omitted target column list refers to the declared parent PK in key order.
            let target_column = if matches!(row.get_ref(4)?, rusqlite::types::ValueRef::Null) {
                let mut pk_rows = pk.query(rusqlite::params![target.name, sequence + 1])?;
                pk_rows
                    .next()?
                    .map(|row| bounded_text(row, 0, &mut text))
                    .transpose()?
            } else {
                Some(bounded_text(row, 4, &mut text)?)
            };
            catalog.foreign_key(
                DiagramRelationship {
                    source: table.clone(),
                    target: Some(target),
                    name: format!("Foreign key {}", id + 1),
                    pairs: Vec::new(),
                    on_update: Some(bounded_text(row, 5, &mut text)?),
                    on_delete: Some(bounded_text(row, 6, &mut text)?),
                    enforcement: DiagramForeignKeyEnforcement::ConnectionDependent,
                    native_id: None,
                    advanced: false,
                },
                DiagramPair {
                    source: Some(source_column),
                    target: target_column,
                },
            )?;
        }
    }
    let mut diagram = catalog.finish();
    diagram.next_after = next_after;
    diagram.notes.push(
        "SQLite lists declared foreign keys. Enforcement is configured per connection.".into(),
    );
    Ok(diagram)
}
