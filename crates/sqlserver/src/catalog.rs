use crate::{Error, Kind, Limits, Session};
use datastratum_core::{Row, Value};
use serde::Serialize;
use tokio::sync::watch;

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerCatalogObject")]
pub struct CatalogObject {
    pub id: i32,
    pub schema: String,
    pub name: String,
    pub kind: String,
}
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerObjects")]
pub struct Objects {
    pub items: Vec<CatalogObject>,
    pub after: Option<i32>,
}
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerCatalogColumn")]
pub struct CatalogColumn {
    pub ordinal: i32,
    pub name: String,
    pub type_schema: String,
    pub native_type: String,
    pub max_length: i32,
    pub precision: i32,
    pub scale: i32,
    pub nullable: bool,
}
impl Session {
    pub async fn objects(&mut self, after_id: i32, limit: u16) -> Result<Objects, Error> {
        if after_id < 0 || !(1..=100).contains(&limit) {
            return Err(Error::new(Kind::Invalid));
        }
        let sql = format!(
            "SELECT TOP ({}) o.object_id,s.name,o.name,CONVERT(nvarchar(16),CASE o.type WHEN 'U' THEN 'table' ELSE 'view' END) FROM sys.objects AS o JOIN sys.schemas AS s ON s.schema_id=o.schema_id WHERE o.type IN ('U','V') AND o.is_ms_shipped=0 AND o.object_id>{after_id} ORDER BY o.object_id",
            limit + 1
        );
        let items = self
            .catalog_rows(&sql, usize::from(limit) + 1)
            .await?
            .into_iter()
            .map(|row| {
                Ok(CatalogObject {
                    id: number(&row, 0)?,
                    schema: text(&row, 1)?,
                    name: text(&row, 2)?,
                    kind: text(&row, 3)?,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut items = items;
        let more = items.len() > usize::from(limit);
        items.truncate(usize::from(limit));
        let after = more.then(|| items.last().expect("nonempty page").id);
        Ok(Objects { items, after })
    }
    /// Metadata is limited to the selected catalog object and the login's visibility.
    pub async fn columns(&mut self, object_id: i32) -> Result<Vec<CatalogColumn>, Error> {
        if object_id <= 0 {
            return Err(Error::new(Kind::Invalid));
        }
        let sql = format!(
            "SELECT TOP (257) c.column_id,c.name,SCHEMA_NAME(t.schema_id),t.name,CONVERT(int,c.max_length),CONVERT(int,c.precision),CONVERT(int,c.scale),c.is_nullable FROM sys.columns AS c JOIN sys.objects AS o ON o.object_id=c.object_id JOIN sys.types AS t ON t.user_type_id=c.user_type_id WHERE c.object_id={object_id} AND o.type IN ('U','V') AND o.is_ms_shipped=0 ORDER BY c.column_id"
        );
        let rows = self.catalog_rows(&sql, 257).await?;
        if rows.len() > 256 {
            return Err(Error::new(Kind::Limit));
        }
        rows.into_iter()
            .map(|row| {
                Ok(CatalogColumn {
                    ordinal: number(&row, 0)?,
                    name: text(&row, 1)?,
                    type_schema: text(&row, 2)?,
                    native_type: text(&row, 3)?,
                    max_length: number(&row, 4)?,
                    precision: number(&row, 5)?,
                    scale: number(&row, 6)?,
                    nullable: match row.get(7) {
                        Some(Value::Bool(b)) => *b,
                        _ => return Err(Error::new(Kind::UnsupportedType)),
                    },
                })
            })
            .collect()
    }
    async fn catalog_rows(&mut self, sql: &str, rows: usize) -> Result<Vec<Row>, Error> {
        let (_sender, rx) = watch::channel(false);
        let result = self
            .execute(
                sql,
                Limits {
                    rows,
                    bytes: 1024 * 1024,
                },
                rx,
            )
            .await?;
        let mut sets = result.sets;
        if sets.len() != 1 {
            return Err(Error::new(Kind::Connection));
        }
        let set = sets.pop().unwrap();
        if set.truncated {
            return Err(Error::new(Kind::Limit));
        }
        Ok(set.rows)
    }
}
fn text(row: &Row, n: usize) -> Result<String, Error> {
    match row.get(n) {
        Some(Value::Text(v)) => Ok(v.clone()),
        _ => Err(Error::new(Kind::UnsupportedType)),
    }
}
fn number(row: &Row, n: usize) -> Result<i32, Error> {
    match row.get(n) {
        Some(Value::Int64(v)) => v.parse().map_err(|_| Error::new(Kind::UnsupportedType)),
        _ => Err(Error::new(Kind::UnsupportedType)),
    }
}
