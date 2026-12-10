use super::{Error, Kind, Row, Session, Value, metadata_literal, number, text};
use datastratum_core::{
    DIAGRAM_MAX_COLUMNS, DIAGRAM_MAX_OBJECTS, DIAGRAM_MAX_PAIRS, DiagramCatalog,
    DiagramCatalogError, DiagramColumn, DiagramEngine, DiagramForeignKeyEnforcement,
    DiagramObjectRef, DiagramPage, DiagramPair, DiagramRelationship, LiveDiagram,
};

impl From<DiagramCatalogError> for Error {
    fn from(error: DiagramCatalogError) -> Self {
        Self::new(match error {
            DiagramCatalogError::Limit => Kind::Limit,
            DiagramCatalogError::Changed => Kind::Invalid,
        })
    }
}

const COLUMNS: &str = "SELECT p.schema_name,p.table_name,c.name,
    CONVERT(nvarchar(512),CASE
      WHEN t.is_user_defined=1 THEN QUOTENAME(SCHEMA_NAME(t.schema_id))+'.'+QUOTENAME(t.name)
      WHEN t.name IN ('varchar','varbinary','char','binary','nvarchar','nchar') THEN
          t.name+'('+CASE WHEN c.max_length=-1 THEN 'max' ELSE CONVERT(varchar(5),c.max_length /
              CASE WHEN t.name IN ('nvarchar','nchar') THEN 2 ELSE 1 END) END+')'
      WHEN t.name IN ('decimal','numeric') THEN t.name+'('+CONVERT(varchar(3),c.precision)+','+CONVERT(varchar(3),c.scale)+')'
      WHEN t.name IN ('datetime2','datetimeoffset','time') THEN t.name+'('+CONVERT(varchar(3),c.scale)+')'
      WHEN t.name='float' THEN t.name+'('+CONVERT(varchar(3),c.precision)+')'
      ELSE t.name END), c.is_nullable, CONVERT(int,k.key_ordinal)
    FROM selected p JOIN sys.columns c ON c.object_id=p.object_id
    JOIN sys.types t ON t.user_type_id=c.user_type_id
    LEFT JOIN sys.indexes i ON i.object_id=p.object_id AND i.is_primary_key=1
    LEFT JOIN sys.index_columns k ON k.object_id=p.object_id AND k.index_id=i.index_id
        AND k.column_id=c.column_id AND k.key_ordinal>0
    ORDER BY p.object_id,c.column_id";

const KEYS: &str = "SELECT p.schema_name,p.table_name,k.name,s.name,t.name,a.name,b.name,
    CONVERT(nvarchar(20),REPLACE(k.update_referential_action_desc,'_',' ')),
    CONVERT(nvarchar(20),REPLACE(k.delete_referential_action_desc,'_',' ')),
    k.is_disabled,k.is_not_trusted,k.object_id,
    CONVERT(bit,CASE WHEN k.is_not_for_replication=1 OR EXISTS (
      SELECT 1 FROM sys.extended_properties e WHERE e.class=1 AND e.major_id=k.object_id
    ) THEN 1 ELSE 0 END)
    FROM selected p JOIN sys.foreign_keys k ON k.parent_object_id=p.object_id
    JOIN sys.foreign_key_columns f ON f.constraint_object_id=k.object_id
    JOIN sys.columns a ON a.object_id=p.object_id AND a.column_id=f.parent_column_id
    LEFT JOIN sys.tables t ON t.object_id=f.referenced_object_id
    LEFT JOIN sys.schemas s ON s.schema_id=t.schema_id
    LEFT JOIN sys.columns b ON b.object_id=t.object_id AND b.column_id=f.referenced_column_id
    ORDER BY p.object_id,k.object_id,f.constraint_column_id";

impl Session {
    pub async fn live_diagram(&mut self, page: &DiagramPage) -> Result<LiveDiagram, Error> {
        if self
            .transaction()
            .is_none_or(|transaction| transaction.depth != 0)
        {
            return Err(Error::new(Kind::Invalid));
        }
        if let Some(object) = &page.exact
            && page.names_only != Some(true)
        {
            return self
                .read_diagram_selection(&[object], true)
                .await
                .map(|(diagram, _)| diagram);
        }
        let bound = self.identity().clone();
        let (schema, table) = page.after.as_ref().map_or(("", ""), |table| {
            (table.schema.as_str(), table.name.as_str())
        });
        let schema = literal(schema)?;
        let table = literal(table)?;
        // Search is sent as a bounded UTF-16 literal in a catalog statement, never as SQL.
        let search = literal(&page.search)?;
        let exact = page
            .exact
            .as_ref()
            .map(|object| qualified_filter("s.name", "t.name", object))
            .transpose()?
            .map_or_else(String::new, |filter| format!("AND ({filter})"));
        let related = if let Some(object) = &page.related_to {
            let focus = qualified_filter("fs.name", "f.name", object)?;
            format!("AND EXISTS (SELECT 1 FROM sys.tables f JOIN sys.schemas fs ON fs.schema_id=f.schema_id
                WHERE f.is_ms_shipped=0 AND {focus} AND (t.object_id=f.object_id OR EXISTS (
                    SELECT 1 FROM sys.foreign_keys k
                    WHERE (k.parent_object_id=f.object_id AND k.referenced_object_id=t.object_id)
                       OR (k.parent_object_id=t.object_id AND k.referenced_object_id=f.object_id)
                )))")
        } else {
            String::new()
        };
        let order = "s.name COLLATE Latin1_General_100_BIN2,t.name COLLATE Latin1_General_100_BIN2";
        let selected = format!("SELECT TOP ({{LIMIT}}) t.object_id,s.name AS schema_name,t.name AS table_name
            FROM sys.tables t JOIN sys.schemas s ON s.schema_id=t.schema_id
            WHERE t.is_ms_shipped=0 AND
                (s.name COLLATE Latin1_General_100_BIN2>{schema} OR
                (s.name COLLATE Latin1_General_100_BIN2={schema} AND t.name COLLATE Latin1_General_100_BIN2>{table}))
                AND ({search}=N'' OR CHARINDEX(LOWER({search}),LOWER(s.name+N'.'+t.name))>0)
                {exact} {related}
            ORDER BY {order}");
        let table_query = selected.replace("{LIMIT}", &(DIAGRAM_MAX_OBJECTS + 1).to_string());
        let tables = self
            .catalog_rows(&table_query, DIAGRAM_MAX_OBJECTS + 1)
            .await?;
        let more = tables.len() > DIAGRAM_MAX_OBJECTS;
        let selection = selected.replace("{LIMIT}", &DIAGRAM_MAX_OBJECTS.to_string());
        let page_tables = &tables[..tables.len().min(DIAGRAM_MAX_OBJECTS)];
        let mut diagram = if page.names_only == Some(true) {
            self.diagram_tables(page_tables)?.finish()
        } else {
            self.collect_diagram(&selection, page_tables).await?
        };
        if self.identity() != &bound {
            return Err(Error::new(Kind::Invalid));
        }
        if more {
            let last = &tables[DIAGRAM_MAX_OBJECTS - 1];
            diagram.next_after = Some(DiagramObjectRef::new(text(last, 1)?, text(last, 2)?));
        }
        Ok(diagram)
    }

    pub(crate) async fn read_diagram_scope(
        &mut self,
        objects: &[&DiagramObjectRef],
    ) -> Result<(LiveDiagram, Vec<Row>), Error> {
        self.read_diagram_selection(objects, false).await
    }

    async fn read_diagram_selection(
        &mut self,
        objects: &[&DiagramObjectRef],
        allow_missing: bool,
    ) -> Result<(LiveDiagram, Vec<Row>), Error> {
        if !(1..=2).contains(&objects.len()) {
            return Err(Error::new(Kind::Invalid));
        }
        let mut restrictions = Vec::new();
        for table in objects {
            restrictions.push(format!(
                "({})",
                qualified_filter("s.name", "t.name", table)?
            ));
        }
        let selection = format!("SELECT t.object_id,s.name AS schema_name,t.name AS table_name,
            CONVERT(nvarchar(30),t.create_date,126),CONVERT(nvarchar(30),t.modify_date,126),
            CONVERT(int,s.schema_id),t.is_memory_optimized,t.is_external,
            CONVERT(bit,COALESCE(HAS_PERMS_BY_NAME(QUOTENAME(s.name)+N'.'+QUOTENAME(t.name),'OBJECT','ALTER'),0)),
            CONVERT(bit,COALESCE(HAS_PERMS_BY_NAME(QUOTENAME(s.name)+N'.'+QUOTENAME(t.name),'OBJECT','SELECT'),0)),
            CONVERT(bit,COALESCE(HAS_PERMS_BY_NAME(QUOTENAME(s.name)+N'.'+QUOTENAME(t.name),'OBJECT','REFERENCES'),0))
            FROM sys.tables t JOIN sys.schemas s ON s.schema_id=t.schema_id
            WHERE t.is_ms_shipped=0 AND ({})", restrictions.join(" OR "));
        let lookup = format!("{selection} ORDER BY t.object_id");
        let tables = self.catalog_rows(&lookup, objects.len() + 1).await?;
        if tables.len() != objects.len()
            || objects.iter().any(|object| {
                !tables.iter().any(|row| {
                    row.get(1) == Some(&Value::Text(object.schema.clone()))
                        && row.get(2) == Some(&Value::Text(object.name.clone()))
                })
            })
        {
            if allow_missing {
                let empty =
                    DiagramCatalog::new(DiagramEngine::Sqlserver, self.identity().database.clone());
                return Ok((empty.finish(), vec![]));
            }
            return Err(Error::new(Kind::TargetChanged));
        }
        let mut ids = Vec::new();
        for row in &tables {
            ids.push(number(row, 0)?.to_string());
        }
        let selected = format!("SELECT t.object_id,s.name AS schema_name,t.name AS table_name
            FROM sys.tables t JOIN sys.schemas s ON s.schema_id=t.schema_id WHERE t.object_id IN ({})", ids.join(","));
        let diagram = self.collect_diagram(&selected, &tables).await?;
        if self.catalog_rows(&lookup, objects.len() + 1).await? != tables {
            return Err(Error::new(Kind::TargetChanged));
        }
        Ok((diagram, tables))
    }

    fn diagram_tables(&self, tables: &[Row]) -> Result<DiagramCatalog, Error> {
        let mut catalog =
            DiagramCatalog::new(DiagramEngine::Sqlserver, self.identity().database.clone());
        for row in tables {
            catalog.table(DiagramObjectRef::new(text(row, 1)?, text(row, 2)?))?;
        }
        Ok(catalog)
    }

    async fn collect_diagram(
        &mut self,
        selected: &str,
        tables: &[Row],
    ) -> Result<LiveDiagram, Error> {
        let mut catalog = self.diagram_tables(tables)?;
        let cte = format!("WITH selected AS ({selected})");
        self.diagram_rows(&cte, COLUMNS, DIAGRAM_MAX_COLUMNS, |row| {
            let primary_key_position = if matches!(row.get(5), Some(Value::Null)) {
                None
            } else {
                Some(
                    u32::try_from(number(row, 5)?)
                        .map_err(|_| Error::new(Kind::UnsupportedType))?,
                )
            };
            let nullable = match row.get(4) {
                Some(Value::Bool(nullable)) => *nullable,
                _ => return Err(Error::new(Kind::UnsupportedType)),
            };
            catalog
                .column(
                    &DiagramObjectRef::new(text(row, 0)?, text(row, 1)?),
                    DiagramColumn {
                        name: text(row, 2)?,
                        native_type: text(row, 3)?,
                        nullable: Some(nullable),
                        primary_key_position,
                    },
                )
                .map_err(Into::into)
        })
        .await?;
        self.diagram_rows(&cte, KEYS, DIAGRAM_MAX_PAIRS, |row| {
            let target = optional(row, 3)?
                .zip(optional(row, 4)?)
                .map(|(schema, name)| DiagramObjectRef::new(schema, name));
            catalog
                .foreign_key(
                    DiagramRelationship {
                        source: DiagramObjectRef::new(text(row, 0)?, text(row, 1)?),
                        target,
                        name: text(row, 2)?,
                        pairs: Vec::new(),
                        on_update: optional(row, 7)?,
                        on_delete: optional(row, 8)?,
                        enforcement: match (row.get(9), row.get(10)) {
                            (Some(Value::Bool(true)), Some(Value::Bool(_))) => {
                                DiagramForeignKeyEnforcement::Disabled
                            }
                            (Some(Value::Bool(false)), Some(Value::Bool(true))) => {
                                DiagramForeignKeyEnforcement::Unvalidated
                            }
                            (Some(Value::Bool(false)), Some(Value::Bool(false))) => {
                                DiagramForeignKeyEnforcement::Enforced
                            }
                            _ => return Err(Error::new(Kind::UnsupportedType)),
                        },
                        native_id: Some(number(row, 11)?.to_string()),
                        advanced: match row.get(12) {
                            Some(Value::Bool(advanced)) => *advanced,
                            _ => return Err(Error::new(Kind::UnsupportedType)),
                        },
                    },
                    DiagramPair {
                        source: optional(row, 5)?,
                        target: optional(row, 6)?,
                    },
                )
                .map_err(Into::into)
        })
        .await?;
        Ok(catalog.finish())
    }

    async fn diagram_rows(
        &mut self,
        cte: &str,
        sql: &str,
        max: usize,
        mut row: impl FnMut(&Row) -> Result<(), Error>,
    ) -> Result<(), Error> {
        const FETCH: usize = 256;
        let mut offset = 0;
        loop {
            let count = (max - offset + 1).min(FETCH);
            let sql = format!("{cte} {sql} OFFSET {offset} ROWS FETCH NEXT {count} ROWS ONLY");
            let rows = self.catalog_rows(&sql, count).await?;
            offset += rows.len();
            if offset > max {
                return Err(Error::new(Kind::Limit));
            }
            for item in &rows {
                row(item)?;
            }
            if rows.len() < count {
                return Ok(());
            }
        }
    }
}

fn qualified_filter(
    schema_field: &str,
    name_field: &str,
    table: &DiagramObjectRef,
) -> Result<String, Error> {
    let schema = metadata_literal(&table.schema)?;
    let name = metadata_literal(&table.name)?;
    Ok(format!("{schema_field} COLLATE Latin1_General_100_BIN2={schema} AND {name_field} COLLATE Latin1_General_100_BIN2={name}
        AND DATALENGTH({schema_field})=DATALENGTH({schema}) AND DATALENGTH({name_field})=DATALENGTH({name})"))
}

fn literal(text: &str) -> Result<String, Error> {
    if text.is_empty() {
        Ok("N''".into())
    } else {
        metadata_literal(text)
    }
}

fn optional(row: &Row, index: usize) -> Result<Option<String>, Error> {
    if matches!(row.get(index), Some(Value::Null)) {
        Ok(None)
    } else {
        text(row, index).map(Some)
    }
}
