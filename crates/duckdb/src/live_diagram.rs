use crate::{Engine, Error, Kind, Result, Session, SourceKind, literal};
use datastratum_core::{
    DIAGRAM_MAX_COLUMNS, DIAGRAM_MAX_OBJECTS, DIAGRAM_MAX_PAIRS, DiagramCatalog,
    DiagramCatalogError, DiagramColumn, DiagramEngine, DiagramForeignKeyEnforcement, DiagramObject,
    DiagramObjectKind, DiagramObjectRef, DiagramPage, DiagramPair, DiagramRelationship,
    LiveDiagram,
};

impl From<DiagramCatalogError> for Error {
    fn from(error: DiagramCatalogError) -> Self {
        match error {
            DiagramCatalogError::Limit => Kind::Limit,
            DiagramCatalogError::Changed => Kind::Stale,
        }
        .into()
    }
}

impl Session {
    pub fn live_diagram(&mut self, page: &DiagramPage) -> Result<LiveDiagram> {
        self.status()?;
        let result = self.engine.read(|| match self.kind() {
            SourceKind::Database => observe(&self.engine, self.database(), page),
            SourceKind::Parquet => self.parquet_diagram(page),
        });
        self.status()?;
        result
    }

    fn parquet_diagram(&self, page: &DiagramPage) -> Result<LiveDiagram> {
        let name = self
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Parquet source");
        let mut notes = vec![
            "Parquet exposes file fields. Table keys and relationships are unavailable.".to_owned(),
        ];
        let mut objects = Vec::new();
        if page.after.is_none()
            && page.related_to.is_none()
            && page
                .exact
                .as_ref()
                .is_none_or(|file| file.schema.is_empty() && file.name == name)
            && name.to_lowercase().contains(&page.search.to_lowercase())
        {
            let columns = if page.names_only == Some(true) {
                Vec::new()
            } else {
                let metadata = self.resolve_relation(&self.engine, None)?;
                if metadata.limited {
                    notes.push(
                        "The file footer exceeded the supported column display limit.".into(),
                    );
                }
                metadata
                    .columns
                    .into_iter()
                    .map(|column| DiagramColumn {
                        name: column.name,
                        native_type: column.native_type,
                        nullable: None,
                        primary_key_position: None,
                    })
                    .collect()
            };
            objects.push(DiagramObject {
                schema: String::new(),
                name: name.to_owned(),
                kind: DiagramObjectKind::File,
                columns,
                details: Vec::new(),
            });
        }
        Ok(LiveDiagram {
            engine: DiagramEngine::Duckdb,
            database: name.to_owned(),
            objects,
            relationships: Vec::new(),
            notes,
            next_after: None,
        })
    }
}

pub(super) fn observe(engine: &Engine, database: &str, page: &DiagramPage) -> Result<LiveDiagram> {
    let (schema, table) = page.after.as_ref().map_or(("", ""), |table| {
        (table.schema.as_str(), table.name.as_str())
    });
    let schema = literal(schema);
    let table = literal(table);
    let search = literal(&page.search);
    let exact = page.exact.as_ref().map_or_else(String::new, |table| {
        format!(
            "AND schema_name={} AND table_name={}",
            literal(&table.schema),
            literal(&table.name)
        )
    });
    let related = page.related_to.as_ref().map_or_else(String::new, |table| {
        let schema = literal(&table.schema);
        let name = literal(&table.name);
        format!("AND EXISTS (
            SELECT 1 FROM system.main.duckdb_tables() f
            WHERE f.database_name=system.main.current_database() AND NOT f.internal AND NOT f.temporary
              AND f.schema_name={schema} AND f.table_name={name} AND t.schema_name=f.schema_name
              AND (t.table_oid=f.table_oid OR EXISTS (
                SELECT 1 FROM system.main.duckdb_constraints() k
                WHERE k.database_name=system.main.current_database() AND k.constraint_type='FOREIGN KEY'
                  AND ((k.table_oid=f.table_oid AND lower(k.referenced_table)=lower(t.table_name))
                    OR (k.table_oid=t.table_oid AND lower(k.referenced_table)=lower(f.table_name)))
              ))
        )")
    });
    let selected = format!(
        "SELECT schema_name,table_name,table_oid
        FROM system.main.duckdb_tables() t
        WHERE database_name=system.main.current_database() AND NOT internal AND NOT temporary
          AND (schema_name>{schema} OR (schema_name={schema} AND table_name>{table}))
          AND contains(lower(schema_name||'.'||table_name),lower({search}))
          {exact} {related}
        ORDER BY schema_name,table_name"
    );
    let max_bytes = 4 * 1024 * 1024;
    let (tables, more) = engine.strings(
        &format!(
            "SELECT schema_name,table_name
        FROM ({selected} LIMIT {}) ORDER BY schema_name,table_name",
            DIAGRAM_MAX_OBJECTS + 1
        ),
        2,
        DIAGRAM_MAX_OBJECTS,
        max_bytes,
    )?;
    let mut catalog = DiagramCatalog::new(DiagramEngine::Duckdb, database.into());
    let mut last = None;
    for row in tables {
        let mut fields = row.into_iter();
        let table = DiagramObjectRef::new(text(&mut fields)?, text(&mut fields)?);
        catalog.table(table.clone())?;
        last = Some(table);
    }
    if page.names_only == Some(true) {
        let mut diagram = catalog.finish();
        diagram.next_after = last.filter(|_| more);
        return Ok(diagram);
    }
    let selected =
        format!("WITH selected AS MATERIALIZED ({selected} LIMIT {DIAGRAM_MAX_OBJECTS})");
    let column_sql = format!("{selected}
        SELECT t.schema_name,t.table_name,c.column_name,c.data_type,c.is_nullable::VARCHAR,
           list_position(pk.constraint_column_names,c.column_name)::VARCHAR
        FROM selected t JOIN system.main.duckdb_columns() c ON c.table_oid=t.table_oid
        LEFT JOIN system.main.duckdb_constraints() pk ON pk.table_oid=t.table_oid AND pk.constraint_type='PRIMARY KEY'
        WHERE c.database_name=system.main.current_database()
        ORDER BY t.schema_name,t.table_name,c.column_index LIMIT {}", DIAGRAM_MAX_COLUMNS + 1);
    let (columns, limited) = engine.strings(&column_sql, 6, DIAGRAM_MAX_COLUMNS, max_bytes)?;
    if limited {
        return Err(Kind::Limit.into());
    }
    for row in columns {
        let mut fields = row.into_iter();
        let table = DiagramObjectRef::new(text(&mut fields)?, text(&mut fields)?);
        let name = text(&mut fields)?;
        let native_type = text(&mut fields)?;
        let nullable = match text(&mut fields)?.as_str() {
            "true" => true,
            "false" => false,
            _ => return Err(Kind::Invalid.into()),
        };
        let primary_key_position = fields
            .next()
            .flatten()
            .map(|position| {
                position
                    .parse::<u32>()
                    .map_err(|_| Error::from(Kind::Invalid))
            })
            .transpose()?;
        catalog.column(
            &table,
            DiagramColumn {
                name,
                native_type,
                nullable: Some(nullable),
                primary_key_position,
            },
        )?;
    }
    let key_sql = format!(
        "{selected}
        SELECT t.schema_name,t.table_name,k.constraint_name,coalesce(r.table_name,k.referenced_table),
            k.constraint_column_names[pair.position],k.referenced_column_names[pair.position]
        FROM selected t JOIN system.main.duckdb_constraints() k ON k.table_oid=t.table_oid
        LEFT JOIN system.main.duckdb_tables() r ON r.database_name=k.database_name AND r.schema_name=t.schema_name
          AND lower(r.table_name)=lower(k.referenced_table) AND NOT r.internal AND NOT r.temporary
        CROSS JOIN LATERAL unnest(range(1,len(k.constraint_column_names)+1)) pair(position)
        WHERE k.database_name=system.main.current_database() AND k.constraint_type='FOREIGN KEY'
        ORDER BY t.schema_name,t.table_name,k.constraint_index,pair.position LIMIT {}",
        DIAGRAM_MAX_PAIRS + 1
    );
    let (keys, limited) = engine.strings(&key_sql, 6, DIAGRAM_MAX_PAIRS, max_bytes)?;
    if limited {
        return Err(Kind::Limit.into());
    }
    for row in keys {
        let mut fields = row.into_iter();
        let schema = text(&mut fields)?;
        let table = text(&mut fields)?;
        let name = text(&mut fields)?;
        let target = text(&mut fields)?;
        catalog.foreign_key(
            DiagramRelationship {
                source: DiagramObjectRef::new(&schema, table),
                target: Some(DiagramObjectRef::new(schema, target)),
                name,
                pairs: Vec::new(),
                on_update: Some("NO ACTION".into()),
                on_delete: Some("NO ACTION".into()),
                enforcement: DiagramForeignKeyEnforcement::Enforced,
                native_id: None,
                advanced: false,
            },
            DiagramPair {
                source: fields.next().flatten(),
                target: fields.next().flatten(),
            },
        )?;
    }
    let mut diagram = catalog.finish();
    if more {
        diagram.next_after = Some(last.ok_or(Kind::Limit)?);
    }
    Ok(diagram)
}

fn text(fields: &mut impl Iterator<Item = Option<String>>) -> Result<String> {
    let field = fields.next().flatten().ok_or(Kind::Invalid)?;
    if field.len() > 4096 {
        return Err(Kind::Limit.into());
    }
    Ok(field)
}
