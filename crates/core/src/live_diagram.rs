//! Live catalog data projected into the database diagram.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;

pub const DIAGRAM_MAX_OBJECTS: usize = 128;
pub const DIAGRAM_MAX_COLUMNS: usize = 16_384;
pub const DIAGRAM_MAX_PAIRS: usize = 8_192;
const DIAGRAM_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiagramEngine {
    Postgres,
    Mysql,
    Mariadb,
    Sqlite,
    Duckdb,
    Sqlserver,
    Mongodb,
    Redis,
    Valkey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LiveDiagramTarget {
    pub engine: DiagramEngine,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramObjectRef {
    pub schema: String,
    pub name: String,
}

impl DiagramObjectRef {
    pub fn new(schema: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            schema: schema.into(),
            name: name.into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramPage {
    pub after: Option<DiagramObjectRef>,
    pub search: String,
    #[serde(default)]
    pub include_system_tables: bool,
    #[serde(default)]
    #[ts(optional)]
    pub exact: Option<DiagramObjectRef>,
    /// Return matching object identities without reading their details.
    #[serde(default)]
    #[ts(optional)]
    pub names_only: Option<bool>,
    /// Return the selected table and accessible tables with a direct foreign key to or from it.
    #[serde(default)]
    #[ts(optional)]
    pub related_to: Option<DiagramObjectRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiagramObjectKind {
    Table,
    Collection,
    KeyGroup,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramColumn {
    pub name: String,
    pub native_type: String,
    pub nullable: Option<bool>,
    pub primary_key_position: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramFact {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramObject {
    pub schema: String,
    pub name: String,
    pub kind: DiagramObjectKind,
    pub columns: Vec<DiagramColumn>,
    pub details: Vec<DiagramFact>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramPair {
    pub source: Option<String>,
    pub target: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramRelationship {
    pub source: DiagramObjectRef,
    /// The native catalog can expose a constraint without showing its target.
    pub target: Option<DiagramObjectRef>,
    pub name: String,
    pub pairs: Vec<DiagramPair>,
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
    pub enforcement: DiagramForeignKeyEnforcement,
    /// Opaque key identity where the native catalog exposes one.
    pub native_id: Option<String>,
    /// The basic replacement form would discard native properties of this key.
    pub advanced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiagramForeignKeyEnforcement {
    Enforced,
    Unvalidated,
    Disabled,
    ConnectionDependent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LiveDiagram {
    pub engine: DiagramEngine,
    pub database: String,
    pub objects: Vec<DiagramObject>,
    pub relationships: Vec<DiagramRelationship>,
    pub notes: Vec<String>,
    pub next_after: Option<DiagramObjectRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DiagramCatalogError {
    #[error("This database exceeds the live diagram metadata limit.")]
    Limit,
    #[error("The catalog changed while the diagram was loading. Refresh the diagram.")]
    Changed,
}

/// Collect a bounded graph from native rows. Drivers establish metadata visibility
/// and feed columns and relationship components in their native ordinal order.
pub struct DiagramCatalog {
    engine: DiagramEngine,
    database: String,
    objects: BTreeMap<DiagramObjectRef, DiagramObject>,
    relationships: BTreeMap<(DiagramObjectRef, String), DiagramRelationship>,
    bytes: usize,
    columns: usize,
    pairs: usize,
}

impl DiagramCatalog {
    pub fn new(engine: DiagramEngine, database: String) -> Self {
        Self {
            engine,
            database,
            objects: BTreeMap::new(),
            relationships: BTreeMap::new(),
            bytes: 0,
            columns: 0,
            pairs: 0,
        }
    }

    pub fn table(&mut self, qualified: DiagramObjectRef) -> Result<(), DiagramCatalogError> {
        if self.objects.len() >= DIAGRAM_MAX_OBJECTS {
            return Err(DiagramCatalogError::Limit);
        }
        self.reserve(qualified.schema.len() + qualified.name.len())?;
        let object = DiagramObject {
            schema: qualified.schema.clone(),
            name: qualified.name.clone(),
            kind: DiagramObjectKind::Table,
            columns: Vec::new(),
            details: Vec::new(),
        };
        if self.objects.insert(qualified, object).is_some() {
            return Err(DiagramCatalogError::Changed);
        }
        Ok(())
    }

    pub fn column(
        &mut self,
        table: &DiagramObjectRef,
        column: DiagramColumn,
    ) -> Result<(), DiagramCatalogError> {
        self.columns += 1;
        if self.columns > DIAGRAM_MAX_COLUMNS {
            return Err(DiagramCatalogError::Limit);
        }
        self.reserve(column.name.len() + column.native_type.len())?;
        self.objects
            .get_mut(table)
            .ok_or(DiagramCatalogError::Changed)?
            .columns
            .push(column);
        Ok(())
    }

    pub fn foreign_key(
        &mut self,
        mut key: DiagramRelationship,
        pair: DiagramPair,
    ) -> Result<(), DiagramCatalogError> {
        self.pairs += 1;
        if self.pairs > DIAGRAM_MAX_PAIRS {
            return Err(DiagramCatalogError::Limit);
        }
        self.reserve(
            key.source.schema.len()
                + key.source.name.len()
                + key.name.len()
                + key
                    .target
                    .as_ref()
                    .map_or(0, |table| table.schema.len() + table.name.len())
                + pair.source.as_ref().map_or(0, String::len)
                + pair.target.as_ref().map_or(0, String::len),
        )?;
        if !self.objects.contains_key(&key.source) {
            return Err(DiagramCatalogError::Changed);
        }
        let group = (key.source.clone(), key.name.clone());
        if let Some(prior) = self.relationships.get_mut(&group) {
            if prior.target != key.target
                || prior.on_update != key.on_update
                || prior.on_delete != key.on_delete
                || prior.enforcement != key.enforcement
                || prior.native_id != key.native_id
                || prior.advanced != key.advanced
            {
                return Err(DiagramCatalogError::Changed);
            }
            prior.pairs.push(pair);
        } else {
            key.pairs.push(pair);
            self.relationships.insert(group, key);
        }
        Ok(())
    }

    fn reserve(&mut self, text_bytes: usize) -> Result<(), DiagramCatalogError> {
        self.bytes += text_bytes + 128;
        if self.bytes > DIAGRAM_BYTES {
            return Err(DiagramCatalogError::Limit);
        }
        Ok(())
    }

    pub fn finish(self) -> LiveDiagram {
        LiveDiagram {
            engine: self.engine,
            database: self.database,
            objects: self.objects.into_values().collect(),
            relationships: self.relationships.into_values().collect(),
            notes: Vec::new(),
            next_after: None,
        }
    }
}
