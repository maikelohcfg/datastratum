//! Structured schema changes generated from a live database diagram.
use crate::{
    DiagramEngine, DiagramForeignKeyEnforcement, DiagramObject, DiagramObjectRef,
    DiagramRelationship,
};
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
    DropForeignKey {
        table: DiagramObjectRef,
        existing: DiagramRelationship,
    },
    ReplaceForeignKey {
        table: DiagramObjectRef,
        existing: DiagramRelationship,
        replacement: DiagramForeignKeyDefinition,
    },
}

impl DiagramChange {
    pub fn table(&self) -> &DiagramObjectRef {
        match self {
            Self::RenameTable { table, .. }
            | Self::RenameColumn { table, .. }
            | Self::AddColumn { table, .. }
            | Self::AddForeignKey { table, .. }
            | Self::DropForeignKey { table, .. }
            | Self::ReplaceForeignKey { table, .. } => table,
        }
    }

    pub fn tables(&self) -> Vec<&DiagramObjectRef> {
        let table = self.table();
        match self.referenced_table() {
            Some(target) if target != table => vec![table, target],
            _ => vec![table],
        }
    }

    pub fn referenced_table(&self) -> Option<&DiagramObjectRef> {
        match self {
            Self::AddForeignKey { target, .. } => Some(target),
            Self::ReplaceForeignKey { replacement, .. } => Some(&replacement.target),
            _ => None,
        }
    }

    pub fn added_foreign_key_name(&self) -> Option<&str> {
        match self {
            Self::AddForeignKey { name, .. } => Some(name),
            Self::ReplaceForeignKey { replacement, .. } => Some(&replacement.name),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagramForeignKeyDefinition {
    pub name: String,
    pub target: DiagramObjectRef,
    pub pairs: Vec<DiagramSchemaPair>,
    pub on_update: DiagramReferentialAction,
    pub on_delete: DiagramReferentialAction,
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
    #[error(
        "The selected table, column or foreign key changed. Refresh the diagram before reviewing again."
    )]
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

fn exact_foreign_key(
    engine: DiagramEngine,
    table: &DiagramObjectRef,
    existing: &DiagramRelationship,
    state: &DiagramSchemaState,
) -> Result<(), DiagramSchemaError> {
    if matches!(engine, DiagramEngine::Sqlite | DiagramEngine::Duckdb) {
        return Err(DiagramSchemaError::Unsupported);
    }
    identifier(engine, &existing.name, false)?;
    if existing.source != *table
        || !state.relationships.iter().any(|key| key == existing)
        || state
            .relationships
            .iter()
            .filter(|key| key.source == *table && key.name == existing.name)
            .count()
            != 1
    {
        return Err(DiagramSchemaError::Drifted);
    }
    Ok(())
}

fn matches_action(
    engine: DiagramEngine,
    expected: DiagramReferentialAction,
    native: Option<&str>,
) -> bool {
    if matches!(engine, DiagramEngine::Mysql | DiagramEngine::Mariadb)
        && matches!(
            expected,
            DiagramReferentialAction::NoAction | DiagramReferentialAction::Restrict
        )
    {
        return matches!(native, Some("NO ACTION" | "RESTRICT"));
    }
    action(engine, expected).is_ok_and(|action| native == Some(action))
}

fn matches_foreign_key(
    engine: DiagramEngine,
    key: &DiagramRelationship,
    target: &DiagramObjectRef,
    pairs: &[DiagramSchemaPair],
    on_update: DiagramReferentialAction,
    on_delete: DiagramReferentialAction,
) -> bool {
    key.target.as_ref() == Some(target)
        && key.pairs.len() == pairs.len()
        && key.pairs.iter().zip(pairs).all(|(native, planned)| {
            native.source.as_ref() == Some(&planned.source)
                && native.target.as_ref() == Some(&planned.target)
        })
        && matches_action(engine, on_update, key.on_update.as_deref())
        && matches_action(engine, on_delete, key.on_delete.as_deref())
}

/// Observe the exact projected outcome of a foreign key change. The caller
/// must establish that it has read the same source table and complete key list.
pub fn diagram_foreign_key_effect(
    engine: DiagramEngine,
    change: &DiagramChange,
    state: &DiagramSchemaState,
) -> bool {
    let key = |name: &str| {
        state
            .relationships
            .iter()
            .find(|key| key.source == *change.table() && key.name == name)
    };
    let added = |name, target, pairs, on_update, on_delete| {
        key(name).is_some_and(|key| {
            matches!(
                key.enforcement,
                DiagramForeignKeyEnforcement::Enforced
                    | DiagramForeignKeyEnforcement::ConnectionDependent
            ) && matches_foreign_key(engine, key, target, pairs, on_update, on_delete)
        })
    };
    match change {
        DiagramChange::AddForeignKey {
            name,
            target,
            pairs,
            on_update,
            on_delete,
            ..
        } => added(
            name.as_str(),
            target,
            pairs.as_slice(),
            *on_update,
            *on_delete,
        ),
        DiagramChange::DropForeignKey { existing, .. } => key(&existing.name).is_none(),
        DiagramChange::ReplaceForeignKey {
            existing,
            replacement,
            ..
        } => {
            (replacement.name == existing.name || key(&existing.name).is_none())
                && added(
                    &replacement.name,
                    &replacement.target,
                    &replacement.pairs,
                    replacement.on_update,
                    replacement.on_delete,
                )
        }
        _ => false,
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
    let validate_new_key = |name: &str,
                            target: &DiagramObjectRef,
                            pairs: &[DiagramSchemaPair],
                            on_update,
                            on_delete,
                            previous_name: Option<&str>| {
        identifier(engine, name, true)?;
        qualified(engine, target)?;
        action(engine, on_update)?;
        action(engine, on_delete)?;
        if pairs.is_empty() || pairs.len() > 16 {
            return Err(DiagramSchemaError::Invalid);
        }
        if previous_name != Some(name)
            && state
                .relationships
                .iter()
                .any(|key| key.source == *change.table() && key.name == name)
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
        Ok(())
    };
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
            name,
            target,
            pairs,
            on_update,
            on_delete,
            ..
        } => {
            validate_new_key(name, target, pairs, *on_update, *on_delete, None)?;
        }
        DiagramChange::DropForeignKey { table, existing } => {
            exact_foreign_key(engine, table, existing, state)?;
        }
        DiagramChange::ReplaceForeignKey {
            table,
            existing,
            replacement,
        } => {
            exact_foreign_key(engine, table, existing, state)?;
            // MySQL cannot combine a validated ADD (COPY) with DROP FOREIGN KEY.
            // MariaDB can do both in one ALTER, but cannot reuse the old name.
            if engine == DiagramEngine::Mysql
                || engine == DiagramEngine::Mariadb
                    && replacement.name.eq_ignore_ascii_case(&existing.name)
            {
                return Err(DiagramSchemaError::Unsupported);
            }
            if existing.advanced
                || existing.enforcement != DiagramForeignKeyEnforcement::Enforced
                || existing.target.is_none()
                || existing.pairs.is_empty()
                || existing
                    .pairs
                    .iter()
                    .any(|pair| pair.source.is_none() || pair.target.is_none())
            {
                return Err(DiagramSchemaError::Unsupported);
            }
            if replacement.name == existing.name
                && matches_foreign_key(
                    engine,
                    existing,
                    &replacement.target,
                    &replacement.pairs,
                    replacement.on_update,
                    replacement.on_delete,
                )
            {
                return Err(DiagramSchemaError::Invalid);
            }
            validate_new_key(
                &replacement.name,
                &replacement.target,
                &replacement.pairs,
                replacement.on_update,
                replacement.on_delete,
                Some(&existing.name),
            )?;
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
    let drop_clause = |name: &str| {
        let name = identifier(engine, name, false)?;
        let kind = if matches!(engine, Mysql | Mariadb) {
            "FOREIGN KEY"
        } else {
            "CONSTRAINT"
        };
        Ok(format!("DROP {kind} {name}"))
    };
    let add_clause = |name: &str,
                      target: &DiagramObjectRef,
                      pairs: &[DiagramSchemaPair],
                      update,
                      delete| {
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
        let update = action(engine, update)?;
        let delete = action(engine, delete)?;
        Ok(format!(
            "ADD CONSTRAINT {name} FOREIGN KEY ({source_cols}) REFERENCES {target} ({target_cols}) ON UPDATE {update} ON DELETE {delete}"
        ))
    };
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
            let add = add_clause(name, target, pairs, *on_update, *on_delete)?;
            let check = if engine == Sqlserver {
                "WITH CHECK "
            } else {
                ""
            };
            format!("ALTER TABLE {table} {check}{add};")
        }
        DiagramChange::DropForeignKey { existing, .. } => {
            let drop = drop_clause(&existing.name)?;
            format!("ALTER TABLE {table} {drop};")
        }
        DiagramChange::ReplaceForeignKey {
            existing,
            replacement,
            ..
        } => {
            let drop = drop_clause(&existing.name)?;
            let add = add_clause(
                &replacement.name,
                &replacement.target,
                &replacement.pairs,
                replacement.on_update,
                replacement.on_delete,
            )?;
            if engine == Sqlserver {
                return Ok(vec![
                    format!("ALTER TABLE {table} {drop};"),
                    format!("ALTER TABLE {table} WITH CHECK {add};"),
                ]);
            }
            format!("ALTER TABLE {table} {drop}, {add};")
        }
    };
    Ok(vec![stmt])
}
