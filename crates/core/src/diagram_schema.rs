//! Structured schema changes generated from a live database diagram.
use crate::{DiagramEngine, DiagramObject, DiagramObjectRef, DiagramRelationship};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DiagramChange {
    RenameTable {
        table: DiagramObjectRef,
        name: String,
    },
    RenameColumn {
        table: DiagramObjectRef,
        column: String,
        name: String,
    },
    AddColumn {
        table: DiagramObjectRef,
        column: String,
        #[serde(rename = "nativeType")]
        native_type: DiagramColumnType,
        nullable: bool,
    },
    AddForeignKey {
        table: DiagramObjectRef,
        name: String,
        target: DiagramObjectRef,
        pairs: Vec<DiagramSchemaPair>,
        #[serde(rename = "onUpdate")]
        on_update: DiagramReferentialAction,
        #[serde(rename = "onDelete")]
        on_delete: DiagramReferentialAction,
    },
}

impl DiagramChange {
    pub fn table(&self) -> &DiagramObjectRef {
        match self {
            Self::RenameTable { table, .. }
            | Self::RenameColumn { table, .. }
            | Self::AddColumn { table, .. }
            | Self::AddForeignKey { table, .. } => table,
        }
    }

    pub fn tables(&self) -> Vec<&DiagramObjectRef> {
        match self {
            Self::AddForeignKey { table, target, .. } if table != target => vec![table, target],
            _ => vec![self.table()],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiagramColumnType {
    Integer,
    BigInteger,
    Text,
    Boolean,
    Varchar { length: u32 },
    Decimal { precision: u8, scale: u8 },
    Date,
    Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiagramReferentialAction {
    NoAction,
    Restrict,
    Cascade,
    SetNull,
    SetDefault,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramSchemaPair {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagramSchemaState {
    pub fingerprint: String,
    pub objects: Vec<DiagramObject>,
    pub relationships: Vec<DiagramRelationship>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagramSchemaPlan {
    pub change: DiagramChange,
    pub sql: Vec<String>,
    pub baseline: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiagramSchemaOutcomeKind {
    Applied,
    Drifted,
    Failed,
    OutcomeUnknown,
    ObservedBaseline,
    ObservedChange,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramSchemaOutcome {
    pub state: DiagramSchemaOutcomeKind,
    pub message: String,
}

impl DiagramSchemaOutcome {
    pub fn new(state: DiagramSchemaOutcomeKind, message: impl Into<String>) -> Self {
        Self {
            state,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramSchemaReview {
    pub id: String,
    pub sql: Vec<String>,
    pub database: String,
    pub implicit_commit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramSchemaPending {
    pub review: DiagramSchemaReview,
    pub change: DiagramChange,
    pub outcome: DiagramSchemaOutcome,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DiagramSchemaError {
    #[error("The selected table or column changed. Refresh the diagram before reviewing again.")]
    Drifted,
    #[error("The name or column definition is outside this engine’s schema design limits.")]
    Invalid,
    #[error("This schema change is unavailable for the selected database engine or table.")]
    Unsupported,
}

fn sql_literal(value: &str) -> String {
    format!("N'{}'", value.replace('\'', "''"))
}

fn identifier(engine: DiagramEngine, value: &str, new: bool) -> Result<String, DiagramSchemaError> {
    use DiagramEngine::*;
    let allowed = match engine {
        Postgres => value.len() <= 63,
        Mysql | Mariadb => value.chars().count() <= 64,
        Sqlserver => value.encode_utf16().count() <= 128,
        _ => value.len() <= if new { 256 } else { 4096 },
    };
    if !allowed
        || value.is_empty()
        || value.contains('\0')
        || new && value.chars().any(char::is_control)
    {
        return Err(DiagramSchemaError::Invalid);
    }
    Ok(match engine {
        Mysql | Mariadb => format!("`{}`", value.replace('`', "``")),
        Sqlserver => format!("[{}]", value.replace(']', "]]")),
        _ => format!("\"{}\"", value.replace('"', "\"\"")),
    })
}

fn qualified(
    engine: DiagramEngine,
    table: &DiagramObjectRef,
) -> Result<String, DiagramSchemaError> {
    use DiagramEngine::*;
    if match engine {
        Postgres => table.schema.starts_with("pg_") || table.schema == "information_schema",
        Mysql | Mariadb => ["information_schema", "performance_schema", "mysql", "sys"]
            .contains(&table.schema.as_str()),
        Sqlite => table.schema != "main" || table.name.to_ascii_lowercase().starts_with("sqlite_"),
        Sqlserver => ["sys", "INFORMATION_SCHEMA"].contains(&table.schema.as_str()),
        _ => false,
    } {
        return Err(DiagramSchemaError::Unsupported);
    }
    Ok(format!(
        "{}.{}",
        identifier(engine, &table.schema, false)?,
        identifier(engine, &table.name, false)?
    ))
}

fn column_type(
    engine: DiagramEngine,
    native_type: &DiagramColumnType,
) -> Result<String, DiagramSchemaError> {
    use DiagramColumnType::*;
    use DiagramEngine::*;
    Ok(match (engine, native_type) {
        (_, Integer) => "INTEGER".into(),
        (_, BigInteger) => "BIGINT".into(),
        (Sqlserver, Text) => "NVARCHAR(MAX)".into(),
        (_, Text) => "TEXT".into(),
        (Sqlserver, Boolean) => "BIT".into(),
        (_, Boolean) => "BOOLEAN".into(),
        (_, Varchar { length }) if (1..=4_000).contains(length) => format!(
            "{}({length})",
            if engine == Sqlserver {
                "NVARCHAR"
            } else {
                "VARCHAR"
            }
        ),
        (_, Decimal { precision, scale }) if (1..=38).contains(precision) && scale <= precision => {
            format!("DECIMAL({precision},{scale})")
        }
        (_, Date) => "DATE".into(),
        (Sqlserver, Timestamp) => "DATETIME2".into(),
        (Mysql | Mariadb, Timestamp) => "DATETIME".into(),
        (_, Timestamp) => "TIMESTAMP".into(),
        _ => return Err(DiagramSchemaError::Invalid),
    })
}

fn action(
    engine: DiagramEngine,
    action: DiagramReferentialAction,
) -> Result<&'static str, DiagramSchemaError> {
    use DiagramReferentialAction::*;
    match (engine, action) {
        (DiagramEngine::Sqlserver, Restrict)
        | (DiagramEngine::Mysql | DiagramEngine::Mariadb, SetDefault) => {
            Err(DiagramSchemaError::Unsupported)
        }
        (_, NoAction) => Ok("NO ACTION"),
        (_, Restrict) => Ok("RESTRICT"),
        (_, Cascade) => Ok("CASCADE"),
        (_, SetNull) => Ok("SET NULL"),
        (_, SetDefault) => Ok("SET DEFAULT"),
    }
}

pub fn validate_diagram_change(
    engine: DiagramEngine,
    change: &DiagramChange,
    state: &DiagramSchemaState,
) -> Result<(), DiagramSchemaError> {
    if matches!(
        engine,
        DiagramEngine::Mongodb | DiagramEngine::Redis | DiagramEngine::Valkey
    ) {
        return Err(DiagramSchemaError::Unsupported);
    }
    let object = |who: &DiagramObjectRef| {
        state
            .objects
            .iter()
            .find(|object| object.schema == who.schema && object.name == who.name)
            .ok_or(DiagramSchemaError::Drifted)
    };
    let columns = &object(change.table())?.columns;
    let exists = |column: &str| columns.iter().any(|field| field.name == column);
    qualified(engine, change.table())?;
    match change {
        DiagramChange::RenameTable { table, name } => {
            identifier(engine, name, true)?;
            if name == &table.name {
                return Err(DiagramSchemaError::Invalid);
            }
        }
        DiagramChange::RenameColumn { column, name, .. } => {
            identifier(engine, column, false)?;
            identifier(engine, name, true)?;
            if !exists(column) || exists(name) {
                return Err(DiagramSchemaError::Drifted);
            }
        }
        DiagramChange::AddColumn {
            column,
            native_type,
            ..
        } => {
            identifier(engine, column, true)?;
            column_type(engine, native_type)?;
            if exists(column) {
                return Err(DiagramSchemaError::Drifted);
            }
        }
        DiagramChange::AddForeignKey {
            table,
            name,
            target,
            pairs,
            on_update,
            on_delete,
        } => {
            identifier(engine, name, true)?;
            qualified(engine, target)?;
            action(engine, *on_update)?;
            action(engine, *on_delete)?;
            if pairs.is_empty() || pairs.len() > 16 {
                return Err(DiagramSchemaError::Invalid);
            }
            if state
                .relationships
                .iter()
                .any(|key| key.source == *table && key.name == *name)
            {
                return Err(DiagramSchemaError::Drifted);
            }
            let target = object(target)?;
            let mut sources = BTreeSet::new();
            let mut targets = BTreeSet::new();
            for pair in pairs {
                identifier(engine, &pair.source, false)?;
                identifier(engine, &pair.target, false)?;
                if !exists(&pair.source)
                    || !target.columns.iter().any(|field| field.name == pair.target)
                {
                    return Err(DiagramSchemaError::Drifted);
                }
                if !sources.insert(&pair.source) || !targets.insert(&pair.target) {
                    return Err(DiagramSchemaError::Invalid);
                }
            }
        }
    }
    Ok(())
}

/// Compile the operator's structured changes to the exact engine-specific SQL reviewed in the desktop.
pub fn compile_diagram_change(
    engine: DiagramEngine,
    change: &DiagramChange,
    state: &DiagramSchemaState,
) -> Result<Vec<String>, DiagramSchemaError> {
    use DiagramEngine::*;
    validate_diagram_change(engine, change, state)?;
    let table = qualified(engine, change.table())?;
    let stmt = match change {
        DiagramChange::RenameTable { name, .. } => {
            let next = identifier(engine, name, true)?;
            match engine {
                Sqlserver => format!(
                    "EXEC sys.sp_rename @objname={}, @newname={}, @objtype=N'OBJECT';",
                    sql_literal(&table),
                    sql_literal(name)
                ),
                Mysql | Mariadb => format!(
                    "ALTER TABLE {table} RENAME TO {}.{next};",
                    identifier(engine, &change.table().schema, false)?
                ),
                _ => format!("ALTER TABLE {table} RENAME TO {next};"),
            }
        }
        DiagramChange::RenameColumn { column, name, .. } => {
            let column = identifier(engine, column, false)?;
            let next = identifier(engine, name, true)?;
            if engine == Sqlserver {
                format!(
                    "EXEC sys.sp_rename @objname={}, @newname={}, @objtype=N'COLUMN';",
                    sql_literal(&format!("{table}.{column}")),
                    sql_literal(name)
                )
            } else {
                format!("ALTER TABLE {table} RENAME COLUMN {column} TO {next};")
            }
        }
        DiagramChange::AddColumn {
            column,
            native_type,
            nullable,
            ..
        } => {
            let column = identifier(engine, column, true)?;
            let native = column_type(engine, native_type)?;
            let keyword = if engine == Sqlserver { "" } else { "COLUMN " };
            let null = if *nullable { "NULL" } else { "NOT NULL" };
            format!("ALTER TABLE {table} ADD {keyword}{column} {native} {null};")
        }
        DiagramChange::AddForeignKey {
            name,
            target,
            pairs,
            on_update,
            on_delete,
            ..
        } => {
            if matches!(engine, Sqlite | Duckdb) {
                return Err(DiagramSchemaError::Unsupported);
            }
            let name = identifier(engine, name, true)?;
            let target = qualified(engine, target)?;
            let columns = |source: bool| {
                pairs
                    .iter()
                    .map(|pair| {
                        identifier(
                            engine,
                            if source { &pair.source } else { &pair.target },
                            false,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(|columns| columns.join(", "))
            };
            let source_cols = columns(true)?;
            let target_cols = columns(false)?;
            let update = action(engine, *on_update)?;
            let delete = action(engine, *on_delete)?;
            format!(
                "ALTER TABLE {table} ADD CONSTRAINT {name} FOREIGN KEY ({source_cols}) REFERENCES {target} ({target_cols}) ON UPDATE {update} ON DELETE {delete};"
            )
        }
    };
    Ok(vec![stmt])
}
