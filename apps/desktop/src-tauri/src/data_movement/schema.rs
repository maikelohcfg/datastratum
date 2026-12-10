use super::adapter::{Column, DataType, ForeignKey, Index, Schema};
use super::mapping::lossless;
use datastratum_core::{
    DiagramObjectRef, DiagramReferentialAction, MOVEMENT_MAX_TABLES, MovementEngine, MovementStep,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const MAX_OBJECTS: usize = MOVEMENT_MAX_TABLES;

pub(super) struct Definition {
    pub source: Schema,
    pub destination: DiagramObjectRef,
    pub foreign_targets: BTreeMap<DiagramObjectRef, DiagramObjectRef>,
}

pub(super) struct Plan {
    pub tables: Vec<Definition>,
    pub conversions: Vec<MovementStep>,
    pub create: Vec<MovementStep>,
    pub finish: Vec<Finish>,
}

pub(super) struct Finish {
    pub object: DiagramObjectRef,
    pub reference: Option<DiagramObjectRef>,
    pub step: MovementStep,
}

pub(super) fn namespace(engine: MovementEngine, database: &str) -> &str {
    use MovementEngine::*;
    match engine {
        Postgres => "public",
        Sqlserver => "dbo",
        Sqlite | Duckdb | Parquet => "main",
        _ => database,
    }
}

pub(super) fn plan(
    source_engine: MovementEngine,
    engine: MovementEngine,
    namespace: &str,
    schemas: BTreeMap<DiagramObjectRef, Schema>,
    issues: &mut Vec<String>,
) -> Plan {
    let targets = schemas
        .keys()
        .map(|object| {
            (
                object.clone(),
                DiagramObjectRef::new(namespace, &object.name),
            )
        })
        .collect();
    plan_with_targets(source_engine, engine, schemas, &targets, issues)
}

pub(super) fn plan_with_targets(
    source_engine: MovementEngine,
    engine: MovementEngine,
    schemas: BTreeMap<DiagramObjectRef, Schema>,
    targets: &BTreeMap<DiagramObjectRef, DiagramObjectRef>,
    issues: &mut Vec<String>,
) -> Plan {
    let inline = matches!(engine, MovementEngine::Sqlite | MovementEngine::Duckdb);
    let all: BTreeSet<_> = schemas.keys().cloned().collect();
    let primary_keys: BTreeMap<_, _> = schemas
        .iter()
        .map(|(name, schema)| (name.clone(), schema.table.primary_key.clone()))
        .collect();
    let order = if inline {
        dependency_order(&schemas, issues)
    } else {
        schemas.keys().cloned().collect()
    };
    let mut plan = Plan {
        tables: vec![],
        conversions: vec![],
        create: vec![],
        finish: vec![],
    };
    let mut schemas = schemas;
    let mut occupied = BTreeSet::new();
    let mut indexes = BTreeSet::new();
    let mut foreign_keys = BTreeSet::new();
    for object in order {
        let Some(source) = schemas.remove(&object) else {
            continue;
        };
        let Some(destination) = targets.get(&object).cloned() else {
            issues.push(format!(
                "Choose a destination name for {}.{}.",
                object.schema, object.name
            ));
            continue;
        };
        if !check_identifier(engine, &destination.schema)
            || !check_identifier(engine, &destination.name)
        {
            issues.push(format!(
                "{}.{} cannot be named exactly in the destination.",
                object.schema, object.name
            ));
        }
        let name = if engine == MovementEngine::Postgres {
            destination.name.clone()
        } else {
            destination.name.to_lowercase()
        };
        if !occupied.insert((destination.schema.clone(), name)) {
            issues.push(format!(
                "More than one source table maps to {}.{}.",
                destination.schema, destination.name
            ));
        }
        for issue in &source.issues {
            issues.push(format!("{}.{}. {issue}", object.schema, object.name));
        }
        if source_engine != engine
            && matches!(
                engine,
                MovementEngine::Mysql | MovementEngine::Mariadb | MovementEngine::Sqlserver
            )
            && source.table.columns.iter().any(|column| {
                matches!(
                    column.data_type,
                    DataType::Text { .. } | DataType::Utf16Text { .. }
                ) && (source.table.primary_key.contains(&column.name)
                    || source.indexes.iter().any(|index| {
                        index.unique && index.columns.iter().any(|(name, _)| name == &column.name)
                    })
                    || source
                        .foreign_keys
                        .iter()
                        .any(|key| key.columns.contains(&column.name)))
            })
        {
            issues.push(format!("{}.{} has a text key whose equality and collation cannot be preserved exactly in the destination.", object.schema, object.name));
        }
        let table_sql = qualified(engine, &destination);
        let mut columns = Vec::new();
        for column in &source.table.columns {
            let network_metadata = matches!(
                source_engine,
                MovementEngine::Postgres | MovementEngine::Mysql | MovementEngine::Mariadb
            );
            if (!column.writable && !network_metadata) || !check_identifier(engine, &column.name) {
                issues.push(format!(
                    "{}.{} cannot be created as an exact writable column.",
                    object.name, column.name
                ));
                continue;
            }
            let Some(data_type) = data_type(engine, column) else {
                issues.push(format!(
                    "{}.{} has no lossless destination type for {}.",
                    object.name, column.name, column.native_type
                ));
                continue;
            };
            if matches!(column.data_type, DataType::Text { limit: Some(_) })
                && matches!(
                    engine,
                    MovementEngine::Sqlserver | MovementEngine::Sqlite | MovementEngine::Duckdb
                )
                || matches!(column.data_type, DataType::Utf16Text { .. })
                    && engine != MovementEngine::Sqlserver
            {
                plan.conversions.push(MovementStep {
                    description: format!("{}.{} uses {} at the destination. Its native text length constraint is widened from {}.", object.name, column.name, data_type, column.native_type),
                    statement: None,
                });
            }
            let nullability = if column.nullable { "" } else { " NOT NULL" };
            let default = source
                .defaults
                .iter()
                .find(|(name, _)| name == &column.name);
            let default = match default {
                Some((_, value)) => match default_literal(engine, value) {
                    Some(text) => format!(" DEFAULT {text}"),
                    None => {
                        issues.push(format!(
                            "{}.{} has a default the destination cannot express exactly.",
                            object.name, column.name
                        ));
                        String::new()
                    }
                },
                None => String::new(),
            };
            if column.defaulted && default.is_empty() {
                issues.push(format!("{}.{} has a native default or identity without an exact destination definition.", object.name, column.name));
            }
            columns.push(format!(
                "{} {data_type}{nullability}{default}",
                quote(engine, &column.name)
            ));
        }
        if source.table.primary_key.is_empty() {
            issues.push(format!(
                "{}.{} has no stable primary key for independently verifying its data.",
                object.schema, object.name
            ));
        } else {
            let pk = names(engine, &source.table.primary_key);
            columns.push(format!("PRIMARY KEY ({pk})"));
        }
        let mut foreign_targets = BTreeMap::new();
        for key in &source.foreign_keys {
            if matches!(
                engine,
                MovementEngine::Mysql | MovementEngine::Mariadb | MovementEngine::Sqlserver
            ) && !foreign_keys.insert(key.name.to_lowercase())
            {
                issues.push(format!(
                    "Foreign key {} collides with another name in the destination namespace.",
                    key.name
                ));
            }
            if !all.contains(&key.target) {
                issues.push(format!(
                    "Foreign key {} requires {}.{}, which could not be reviewed.",
                    key.name, key.target.schema, key.target.name
                ));
                continue;
            }
            if inline && primary_keys.get(&key.target) != Some(&key.target_columns) {
                issues.push(format!("Foreign key {} targets a secondary unique key that must exist before this destination can copy the table.", key.name));
                continue;
            }
            if matches!(engine, MovementEngine::Mysql | MovementEngine::Mariadb)
                && !source.table.primary_key.starts_with(&key.columns)
                && !source.indexes.iter().any(|index| {
                    index.columns.len() >= key.columns.len()
                        && index
                            .columns
                            .iter()
                            .zip(&key.columns)
                            .all(|((name, descending), key)| name == key && !descending)
                })
            {
                issues.push(format!("Foreign key {} needs an explicit leading-column index to avoid an extra implicit destination index.", key.name));
                continue;
            }
            let Some(target) = targets.get(&key.target) else {
                issues.push(format!(
                    "Foreign key {} has no approved destination table.",
                    key.name
                ));
                continue;
            };
            foreign_targets.insert(key.target.clone(), target.clone());
            match foreign_key(engine, target, key) {
                Ok(sql) if inline => columns.push(sql),
                Ok(sql) => plan.finish.push(Finish {
                    object: destination.clone(),
                    reference: Some(target.clone()),
                    step: step(
                        format!("Create foreign key {} on {}", key.name, object.name),
                        format!("ALTER TABLE {table_sql} ADD {sql}"),
                    ),
                }),
                Err(reason) => issues.push(reason),
            }
        }
        plan.create.push(step(
            format!("Create table {}.{}", destination.schema, destination.name),
            format!("CREATE TABLE {table_sql} ({})", columns.join(", ")),
        ));
        for index in &source.indexes {
            if matches!(
                engine,
                MovementEngine::Postgres | MovementEngine::Sqlite | MovementEngine::Duckdb
            ) {
                let name = if engine == MovementEngine::Postgres {
                    index.name.clone()
                } else {
                    index.name.to_lowercase()
                };
                if !indexes.insert((destination.schema.clone(), name)) {
                    issues.push(format!(
                        "Index {} collides with another name in the destination namespace.",
                        index.name
                    ));
                }
            }
            match create_index(engine, &destination, index) {
                Ok(sql) => plan.finish.push(Finish {
                    object: destination.clone(),
                    reference: None,
                    step: step(
                        format!("Create index {} on {}", index.name, object.name),
                        sql,
                    ),
                }),
                Err(reason) => issues.push(reason),
            }
        }
        plan.tables.push(Definition {
            source,
            destination,
            foreign_targets,
        });
    }
    for (namespace, name) in occupied.intersection(&indexes) {
        issues.push(format!(
            "Table and index name {name} collide in destination namespace {namespace}."
        ));
    }
    // Foreign keys may reference a unique secondary index. Establish every
    // index before adding deferred foreign keys.
    plan.finish.sort_by_key(|step| step.reference.is_some());
    plan
}

fn dependency_order(
    schemas: &BTreeMap<DiagramObjectRef, Schema>,
    issues: &mut Vec<String>,
) -> Vec<DiagramObjectRef> {
    let mut pending: BTreeSet<_> = schemas.keys().cloned().collect();
    let mut ordered = Vec::new();
    while !pending.is_empty() {
        let ready = pending
            .iter()
            .find(|object| {
                schemas[*object]
                    .foreign_keys
                    .iter()
                    .all(|key| !pending.contains(&key.target))
            })
            .cloned();
        let Some(ready) = ready else {
            issues.push("The destination applies foreign keys during table creation and cannot migrate this dependency cycle exactly.".into());
            ordered.extend(pending);
            break;
        };
        pending.remove(&ready);
        ordered.push(ready);
    }
    ordered
}

pub(super) fn step(description: String, sql: String) -> MovementStep {
    MovementStep {
        description,
        statement: Some(sql),
    }
}

fn check_identifier(engine: MovementEngine, name: &str) -> bool {
    let max = match engine {
        MovementEngine::Postgres => 63,
        MovementEngine::Mysql | MovementEngine::Mariadb => 64,
        MovementEngine::Sqlserver => 128,
        _ => 255,
    };
    !name.is_empty() && name.len() <= max && !name.chars().any(char::is_control)
}

fn quote(engine: MovementEngine, name: &str) -> String {
    match engine {
        MovementEngine::Mysql | MovementEngine::Mariadb => format!("`{}`", name.replace('`', "``")),
        MovementEngine::Sqlserver => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

fn qualified(engine: MovementEngine, name: &DiagramObjectRef) -> String {
    format!(
        "{}.{}",
        quote(engine, &name.schema),
        quote(engine, &name.name)
    )
}

fn names(engine: MovementEngine, columns: &[String]) -> String {
    columns
        .iter()
        .map(|name| quote(engine, name))
        .collect::<Vec<_>>()
        .join(", ")
}

fn create_index(
    engine: MovementEngine,
    table: &DiagramObjectRef,
    index: &Index,
) -> Result<String, String> {
    if !check_identifier(engine, &index.name) || index.columns.is_empty() {
        return Err(format!(
            "Index {} has no exact destination definition.",
            index.name
        ));
    }
    if engine == MovementEngine::Duckdb && index.columns.iter().any(|(_, descending)| *descending) {
        return Err(format!(
            "DuckDB cannot preserve the ordering of index {}.",
            index.name
        ));
    }
    let columns = index
        .columns
        .iter()
        .map(|(name, descending)| {
            let order = if *descending { " DESC" } else { "" };
            format!("{}{order}", quote(engine, name))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let unique = if index.unique { "UNIQUE " } else { "" };
    let (name, table) = if engine == MovementEngine::Sqlite {
        (
            qualified(engine, &DiagramObjectRef::new(&table.schema, &index.name)),
            quote(engine, &table.name),
        )
    } else {
        (quote(engine, &index.name), qualified(engine, table))
    };
    Ok(format!(
        "CREATE {unique}INDEX {name} ON {table} ({columns})"
    ))
}

fn foreign_key(
    engine: MovementEngine,
    target: &DiagramObjectRef,
    key: &ForeignKey,
) -> Result<String, String> {
    use DiagramReferentialAction::*;
    let action = |value| match value {
        NoAction if matches!(engine, MovementEngine::Mysql | MovementEngine::Mariadb) => {
            Some("RESTRICT")
        }
        NoAction => Some("NO ACTION"),
        Restrict if engine != MovementEngine::Sqlserver => Some("RESTRICT"),
        Cascade if engine != MovementEngine::Duckdb => Some("CASCADE"),
        SetNull if engine != MovementEngine::Duckdb => Some("SET NULL"),
        SetDefault
            if matches!(
                engine,
                MovementEngine::Postgres | MovementEngine::Sqlite | MovementEngine::Sqlserver
            ) =>
        {
            Some("SET DEFAULT")
        }
        _ => None,
    };
    let unavailable = || {
        format!(
            "Foreign key {} has no exact destination definition.",
            key.name
        )
    };
    let update = action(key.on_update).ok_or_else(unavailable)?;
    let delete = action(key.on_delete).ok_or_else(unavailable)?;
    if !check_identifier(engine, &key.name)
        || key.columns.is_empty()
        || key.columns.len() != key.target_columns.len()
    {
        return Err(unavailable());
    }
    let deferred = if key.deferrable {
        if !matches!(engine, MovementEngine::Postgres | MovementEngine::Sqlite) {
            return Err(unavailable());
        }
        " DEFERRABLE INITIALLY IMMEDIATE"
    } else {
        ""
    };
    let target = if engine == MovementEngine::Sqlite {
        quote(engine, &target.name)
    } else {
        qualified(engine, target)
    };
    let actions = if engine == MovementEngine::Duckdb
        && key.on_update == NoAction
        && key.on_delete == NoAction
    {
        String::new()
    } else if engine == MovementEngine::Duckdb {
        return Err(unavailable());
    } else {
        format!(" ON UPDATE {update} ON DELETE {delete}")
    };
    Ok(format!(
        "CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {target} ({}){actions}{deferred}",
        quote(engine, &key.name),
        names(engine, &key.columns),
        names(engine, &key.target_columns)
    ))
}

fn data_type(engine: MovementEngine, column: &Column) -> Option<String> {
    use DataType::*;
    use MovementEngine::*;
    let mysql = matches!(engine, Mysql | Mariadb);
    let local = engine == Sqlite;
    let tds = engine == Sqlserver;
    let ty = match &column.data_type {
        Boolean if !mysql && !local => if tds { "BIT" } else { "BOOLEAN" }.into(),
        Integer { bits, signed } => {
            let bits = *bits + u8::from(!signed && matches!(engine, Postgres | Sqlite | Sqlserver));
            if bits > 64 {
                return None;
            }
            let base = match (engine, *signed, bits) {
                (Sqlite, _, _) => "INTEGER",
                (Mysql | Mariadb | Duckdb, _, 0..=8) | (Sqlserver, false, 0..=9) => "TINYINT",
                (_, _, 0..=16) => "SMALLINT",
                (_, _, 17..=32) => "INTEGER",
                _ => "BIGINT",
            };
            match (engine, signed) {
                (Mysql | Mariadb, false) => format!("{base} UNSIGNED"),
                (Duckdb, false) => format!("U{base}"),
                _ => base.into(),
            }
        }
        Decimal {
            precision: None,
            scale: None,
        } if engine == Postgres => "NUMERIC".into(),
        Decimal {
            precision: Some(p),
            scale: Some(s),
        } if (engine == Postgres && *p <= 1000)
            || (mysql && *p <= 65 && (0..=30).contains(s))
            || (matches!(engine, Duckdb | Sqlserver) && *p <= 38 && *s >= 0 && *s as u16 <= *p) =>
        {
            format!("DECIMAL({p},{s})")
        }
        Float { bits: 0..=32 } if !local => if mysql { "FLOAT" } else { "REAL" }.into(),
        Float { .. } => match engine {
            Mysql | Mariadb => "DOUBLE",
            Duckdb => "DOUBLE",
            Sqlserver => "FLOAT(53)",
            Sqlite => "REAL",
            _ => "DOUBLE PRECISION",
        }
        .into(),
        Text { limit } => match (engine, limit) {
            (Sqlserver, Some(n)) if *n <= 2000 => format!("NVARCHAR({})", 2 * n),
            (Sqlserver, Some(_)) => "NVARCHAR(MAX)".into(),
            (Sqlserver, None) => "NVARCHAR(MAX)".into(),
            (Mysql | Mariadb, Some(n)) if *n <= 4096 => {
                format!("VARCHAR({n}) CHARACTER SET utf8mb4")
            }
            (Mysql | Mariadb, _) => "LONGTEXT CHARACTER SET utf8mb4".into(),
            (Postgres, Some(n)) => format!("VARCHAR({n})"),
            (_, _) => "TEXT".into(),
        },
        Utf16Text { limit } if tds && *limit <= 4000 => format!("NVARCHAR({limit})"),
        Utf16Text { limit } if engine == Postgres => format!("VARCHAR({limit})"),
        Utf16Text { .. } if matches!(engine, Sqlite | Duckdb) => "TEXT".into(),
        Bytes { .. } => match engine {
            Postgres => "BYTEA",
            Sqlserver => "VARBINARY(MAX)",
            Mysql | Mariadb => "LONGBLOB",
            _ => "BLOB",
        }
        .into(),
        Date if !local => "DATE".into(),
        Time { fraction, zoned } if !local && *fraction <= 6 => match (engine, zoned) {
            (Postgres, true) => format!("TIME({fraction}) WITH TIME ZONE"),
            (Postgres | Sqlserver | Mysql | Mariadb, false) => format!("TIME({fraction})"),
            (Duckdb, false) => "TIME".into(),
            _ => return None,
        },
        Timestamp { fraction, zoned } if !local && *fraction <= 7 => match (engine, zoned) {
            (Postgres, tz) if *fraction <= 6 => format!(
                "TIMESTAMP({fraction}){}",
                if *tz { " WITH TIME ZONE" } else { "" }
            ),
            (Mysql | Mariadb, false) if *fraction <= 6 => format!("DATETIME({fraction})"),
            (Sqlserver, false) => format!("DATETIME2({fraction})"),
            (Duckdb, true) if *fraction <= 6 => "TIMESTAMPTZ".into(),
            (Duckdb, false) => if *fraction > 6 {
                "TIMESTAMP_NS"
            } else {
                "TIMESTAMP"
            }
            .into(),
            _ => return None,
        },
        TimestampOffset { fraction } if tds && *fraction <= 7 => {
            format!("DATETIMEOFFSET({fraction})")
        }
        Uuid if matches!(engine, Postgres | Duckdb | Sqlserver) => {
            if tds { "UNIQUEIDENTIFIER" } else { "UUID" }.into()
        }
        Json if column.native_type.eq_ignore_ascii_case("jsonb") && engine == Postgres => {
            "JSONB".into()
        }
        Json if column.native_type.eq_ignore_ascii_case("json")
            && matches!(engine, Postgres | Duckdb) =>
        {
            "JSON".into()
        }
        _ => return None,
    };
    Some(ty)
}

fn default_literal(engine: MovementEngine, value: &datastratum_core::Value) -> Option<String> {
    use datastratum_core::Value;
    match value {
        Value::Null => Some("NULL".into()),
        Value::Bool(value) => Some(
            if engine == MovementEngine::Sqlserver {
                if *value { "1" } else { "0" }
            } else if *value {
                "TRUE"
            } else {
                "FALSE"
            }
            .into(),
        ),
        Value::Int64(n) if n.parse::<i64>().is_ok() => Some(n.clone()),
        Value::UInt64(n) if n.parse::<u64>().is_ok() => Some(n.clone()),
        Value::Decimal(n)
            if !n.is_empty()
                && n.bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'.' | b'-' | b'+'))
                && n.bytes().any(|b| b.is_ascii_digit())
                && n.get(1..).is_some_and(|s| !s.contains(['+', '-']))
                && n.matches('.').count() <= 1 =>
        {
            Some(n.clone())
        }
        Value::Text(text) if !text.chars().any(char::is_control) && !text.contains('\\') => {
            let prefix = if engine == MovementEngine::Sqlserver {
                "N"
            } else {
                ""
            };
            Some(format!("{prefix}'{}'", text.replace('\'', "''")))
        }
        _ => None,
    }
}

pub(super) fn compare(
    engine: MovementEngine,
    expected: &Definition,
    observed: &Schema,
    full: bool,
) -> Result<(), String> {
    let source = &expected.source;
    let errors = || {
        format!(
            "The fresh destination schema for {}.{} differs from the approved definition.",
            expected.destination.schema, expected.destination.name
        )
    };
    if !observed.issues.is_empty()
        || observed.table.object != expected.destination
        || source.table.primary_key != observed.table.primary_key
        || source.table.columns.len() != observed.table.columns.len()
        || !source
            .table
            .columns
            .iter()
            .zip(&observed.table.columns)
            .all(|(a, b)| {
                a.name == b.name
                    && a.nullable == b.nullable
                    && a.defaulted == b.defaulted
                    && lossless(&a.data_type, &b.data_type)
            })
        || source
            .defaults
            .iter()
            .any(|default| !observed.defaults.contains(default))
    {
        return Err(errors());
    }
    if full
        && (source.indexes.len() != observed.indexes.len()
            || source
                .indexes
                .iter()
                .any(|index| !observed.indexes.contains(index))
            || !foreign_keys_match(engine, source, observed, &expected.foreign_targets))
    {
        return Err(errors());
    }
    Ok(())
}

fn foreign_keys_match(
    engine: MovementEngine,
    source: &Schema,
    observed: &Schema,
    targets: &BTreeMap<DiagramObjectRef, DiagramObjectRef>,
) -> bool {
    if source.foreign_keys.len() != observed.foreign_keys.len() {
        return false;
    }
    let names_exposed = !matches!(engine, MovementEngine::Sqlite | MovementEngine::Duckdb);
    let normalize = |key: &mut ForeignKey| {
        if matches!(engine, MovementEngine::Mysql | MovementEngine::Mariadb) {
            for action in [&mut key.on_update, &mut key.on_delete] {
                if *action == DiagramReferentialAction::NoAction {
                    *action = DiagramReferentialAction::Restrict;
                }
            }
        }
    };
    let mut unmatched = observed.foreign_keys.clone();
    unmatched.iter_mut().for_each(normalize);
    source.foreign_keys.iter().all(|key| {
        let mut expected = key.clone();
        normalize(&mut expected);
        let Some(target) = targets.get(&key.target) else {
            return false;
        };
        expected.target.clone_from(target);
        let index = unmatched.iter().position(|key| {
            if !names_exposed {
                expected.name.clone_from(&key.name);
            }
            &expected == key
        });
        if let Some(index) = index {
            unmatched.swap_remove(index);
            true
        } else {
            false
        }
    })
}
