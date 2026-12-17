use super::*;
use datastratum_core::{
    TableEditAction, TableFieldEdit, TableReviewParameter, TableReviewStatement,
};
use std::collections::HashSet;

#[derive(Clone)]
pub struct Change {
    owner: Arc<Owner>,
    action: TableEditAction,
    original: Option<Vec<Value>>,
    fields: Vec<(usize, Value)>,
    sql: String,
}

impl Change {
    pub fn original(&self) -> Option<&[Value]> {
        self.original.as_deref()
    }
    pub fn same_identity(&self, other: &Self) -> bool {
        match (self.key(), other.key()) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
    fn key(&self) -> Option<Vec<Value>> {
        self.owner
            .shape
            .key
            .iter()
            .map(|&i| {
                self.original
                    .as_ref()
                    .map(|row| row[i].clone())
                    .or_else(|| {
                        self.fields
                            .iter()
                            .find(|(column, _)| *column == i)
                            .map(|(_, value)| value.clone())
                    })
            })
            .collect()
    }
    fn bindings(&self) -> Vec<(usize, Value)> {
        self.fields
            .iter()
            .cloned()
            .chain(
                self.original
                    .as_ref()
                    .into_iter()
                    .flat_map(|row| self.owner.shape.key.iter().map(|&i| (i, row[i].clone()))),
            )
            .collect()
    }
    pub fn statement(&self, change_id: String) -> TableReviewStatement {
        let parameters = self
            .bindings()
            .into_iter()
            .map(|(i, value)| {
                let label = self.owner.shape.columns[i].name.clone();
                let (native_type, value) = match value {
                    Value::Null => ("NULL", None),
                    Value::Int64(v) => ("INTEGER", Some(v)),
                    Value::Float(v) => ("REAL", Some(v)),
                    Value::Text(v) => ("TEXT", Some(v)),
                    Value::Bytes(v) | Value::NativeBinary(v) => (
                        if matches!(self.owner.shape.columns[i].declared_type.as_str(), "BLOB") {
                            "BLOB"
                        } else {
                            "native bytes"
                        },
                        Some(v.iter().map(|b| format!("{b:02x}")).collect()),
                    ),
                    _ => unreachable!("SQLite changes only contain native storage classes"),
                };
                TableReviewParameter {
                    label,
                    native_type: native_type.into(),
                    value,
                }
            })
            .collect();
        TableReviewStatement {
            change_id,
            sql: self.sql.clone(),
            parameters,
        }
    }

    fn matches_result(&self, row: &[Value]) -> bool {
        let shape = &self.owner.shape;
        self.fields
            .iter()
            .all(|(i, value)| row[*i] == applied(shape, *i, value))
            && self.original.as_ref().is_none_or(|before| {
                before.iter().zip(row).enumerate().all(|(i, (old, new))| {
                    old == new || self.fields.iter().any(|(field, _)| i == *field)
                })
            })
    }
}

fn affinity(ty: &str) -> &'static str {
    let ty = ty.to_ascii_uppercase();
    if ty.contains("INT") {
        "INTEGER"
    } else if ty.contains("CHAR") || ty.contains("CLOB") || ty.contains("TEXT") {
        "TEXT"
    } else if ty.contains("REAL") || ty.contains("FLOA") || ty.contains("DOUB") {
        "REAL"
    } else if ty.contains("BLOB") {
        "BLOB"
    } else if ty.is_empty()
        || ty == "ANY"
        || ty.contains("JSON")
        || ty.contains("DATE")
        || ty.contains("TIME")
    {
        "TEXT"
    } else if ty.contains("BOOL") {
        "BOOLEAN"
    } else {
        "NUMERIC"
    }
}

/// The value SQLite stores for `value` after the column's affinity. NUMERIC and
/// INTEGER affinity keep a REAL that is exactly a 64-bit integer as INTEGER.
/// An ANY column of a STRICT table keeps every value as it was bound.
fn applied(shape: &Shape, column: usize, value: &Value) -> Value {
    let ty = shape.columns[column].declared_type.to_ascii_uppercase();
    let integer_affinity = ty.contains("INT")
        || !(ty.is_empty()
            || (shape.object.strict && ty == "ANY")
            || ["CHAR", "CLOB", "TEXT", "BLOB", "REAL", "FLOA", "DOUB"]
                .iter()
                .any(|name| ty.contains(name)));
    if let Value::Float(text) = value
        && integer_affinity
        && let Ok(n) = text.parse::<f64>()
        && n.fract() == 0.0
        && n > -9_223_372_036_854_775_808.0
        && n < 9_223_372_036_854_775_808.0
    {
        return Value::Int64((n as i64).to_string());
    }
    value.clone()
}

/// Sign, significant digits and decimal point position of a decimal literal.
fn decimal(text: &str) -> Option<(bool, String, i64)> {
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(at) => (&text[..at], text[at + 1..].parse::<i64>().ok()?),
        None => (text, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if (whole.is_empty() && fraction.is_empty())
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{whole}{fraction}");
    let significant = digits.trim_start_matches('0');
    let point = i64::try_from(whole.len()).ok()?
        - i64::try_from(digits.len() - significant.len()).ok()?
        + exponent;
    let significant = significant.trim_end_matches('0');
    Some(if significant.is_empty() {
        (false, String::new(), 0)
    } else {
        (negative, significant.into(), point)
    })
}

fn input(column: &Column, original: Option<&Value>, raw: Option<&str>) -> Result<Value> {
    let Some(raw) = raw else {
        return column
            .nullable
            .then_some(Value::Null)
            .ok_or_else(|| Failure::Invalid.into());
    };
    if raw.len() > 8192 {
        return Err(Failure::Limit.into());
    }
    let declared = affinity(&column.declared_type);
    let storage = match original {
        Some(Value::Int64(_)) if declared == "BOOLEAN" => "BOOLEAN",
        Some(Value::Int64(_)) if declared == "NUMERIC" => "NUMERIC",
        Some(Value::Float(_)) if matches!(declared, "INTEGER" | "NUMERIC") => "NUMERIC",
        Some(Value::Int64(_)) => "INTEGER",
        Some(Value::Float(_)) => "REAL",
        Some(Value::Text(_)) => "TEXT",
        Some(Value::Bytes(_)) => "BLOB",
        Some(Value::NativeBinary(_)) => return Err(Failure::Denied.into()),
        _ => affinity(&column.declared_type),
    };
    let invalid = || Error::from(Failure::Invalid);
    let real = || {
        let n = raw
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| Error::invalid_value("Enter a number for this column."))?;
        let text = n.to_string();
        if decimal(raw) != decimal(&text) {
            return Err(Error::invalid_value(
                "SQLite REAL cannot store this number exactly. Enter fewer significant digits.",
            ));
        }
        Ok(Value::Float(text))
    };
    Ok(match storage {
        "INTEGER" => Value::Int64(
            raw.parse::<i64>()
                .map_err(|_| Error::invalid_value("Enter a whole number for this INTEGER value."))?
                .to_string(),
        ),
        "BOOLEAN" => Value::Int64(match raw {
            "true" | "1" => "1".into(),
            "false" | "0" => "0".into(),
            _ => return Err(invalid()),
        }),
        "REAL" => real()?,
        "NUMERIC" => raw
            .parse::<i64>()
            .map(|n| Value::Int64(n.to_string()))
            .or_else(|_| real())?,
        "BLOB" => {
            let bytes = raw.strip_prefix("\\x").unwrap_or(raw).as_bytes();
            if !bytes.len().is_multiple_of(2) {
                return Err(invalid());
            }
            Value::Bytes(
                bytes
                    .chunks_exact(2)
                    .map(|pair| {
                        let text = std::str::from_utf8(pair).map_err(|_| invalid())?;
                        u8::from_str_radix(text, 16).map_err(|_| invalid())
                    })
                    .collect::<Result<_>>()?,
            )
        }
        _ => {
            if column.declared_type.to_ascii_uppercase().contains("JSON") {
                serde_json::from_str::<serde_json::Value>(raw).map_err(|_| invalid())?;
            }
            Value::Text(raw.into())
        }
    })
}

impl Page {
    pub fn change(
        &self,
        row: Option<usize>,
        action: TableEditAction,
        fields: &[TableFieldEdit],
    ) -> Result<Change> {
        let shape = &self.owner.shape;
        if self.read_only.is_some() || shape.key.is_empty() || fields.len() > shape.columns.len() {
            return Err(Failure::Denied.into());
        }
        let original = if let Some(row) = row {
            if self.row_reason(row).is_some() {
                return Err(Failure::Denied.into());
            }
            Some(
                self.rows
                    .get(row)
                    .ok_or(Failure::Invalid)?
                    .iter()
                    .cloned()
                    .collect::<Option<Vec<_>>>()
                    .ok_or(Failure::Limit)?,
            )
        } else {
            None
        };
        let mut seen = HashSet::new();
        let mut parsed = Vec::new();
        for field in fields {
            let index = usize::try_from(field.column).map_err(|_| Failure::Invalid)?;
            let column = shape.columns.get(index).ok_or(Failure::Invalid)?;
            if !seen.insert(index)
                || (action == TableEditAction::Update && !column.editable)
                || (action == TableEditAction::Insert && !column.insertable)
            {
                return Err(Failure::Denied.into());
            }
            let value = input(
                column,
                original.as_ref().map(|row| &row[index]),
                field.value.as_deref(),
            )?;
            if original
                .as_ref()
                .is_none_or(|row| row[index] != applied(shape, index, &value))
            {
                parsed.push((index, value));
            }
        }
        let table = shape.table_sql();
        let sql = match action {
            TableEditAction::Insert if original.is_none() => {
                if shape
                    .columns
                    .iter()
                    .enumerate()
                    .any(|(i, col)| !col.nullable && !col.has_default && !seen.contains(&i))
                {
                    return Err(Failure::Invalid.into());
                }
                if parsed.is_empty() {
                    format!("INSERT OR ABORT INTO {table} DEFAULT VALUES")
                } else {
                    let columns = parsed
                        .iter()
                        .map(|(i, _)| quote(&shape.columns[*i].name))
                        .collect::<Vec<_>>();
                    format!(
                        "INSERT OR ABORT INTO {table} ({}) VALUES ({})",
                        columns.join(", "),
                        vec!["?"; columns.len()].join(", ")
                    )
                }
            }
            TableEditAction::Update if original.is_some() && !parsed.is_empty() => {
                let assignments = parsed
                    .iter()
                    .map(|(i, _)| format!("{} = ?", quote(&shape.columns[*i].name)))
                    .collect::<Vec<_>>();
                format!(
                    "UPDATE OR ABORT {table} SET {} WHERE {}",
                    assignments.join(", "),
                    shape.predicate("=")
                )
            }
            TableEditAction::Delete
                if original.is_some() && fields.is_empty() && shape.can_delete =>
            {
                format!("DELETE FROM {table} WHERE {}", shape.predicate("="))
            }
            _ => return Err(Failure::Invalid.into()),
        };
        let sql = if action == TableEditAction::Delete {
            sql
        } else {
            format!("{sql} RETURNING {}", rows::projection(shape))
        };
        Ok(Change {
            owner: self.owner.clone(),
            action,
            original,
            fields: parsed,
            sql,
        })
    }
}

pub enum BatchApply {
    Committed,
    Conflict(usize, Option<Vec<Value>>),
    RolledBack(Error),
    Unknown(Error, Vec<Option<Vec<Value>>>),
}

impl Table {
    pub fn apply_batch(&mut self, changes: &[Change]) -> Result<BatchApply> {
        self.active()?;
        if changes.is_empty()
            || changes.len() > 32
            || changes.iter().any(|c| !Arc::ptr_eq(&self.owner, &c.owner))
        {
            return Err(Failure::Invalid.into());
        }
        if self.file.access != Access::ReadWrite || self.owner.shape.read_only.is_some() {
            return Err(Failure::Denied.into());
        }
        self.file.status()?;
        if !self.file.db.is_autocommit() {
            return Err(Failure::Unavailable.into());
        }
        let started = budget(&mut self.file.db)?;
        let mut keys = Vec::new();
        let attempt = (|| {
            self.file.db.execute_batch("BEGIN IMMEDIATE")?;
            self.owner.shape.validate(&self.file.db)?;
            for (index, change) in changes.iter().enumerate() {
                let key = change.key();
                if let Some(key) = &key {
                    let current = rows::lookup_key(&self.file.db, &self.owner.shape, key)?;
                    if change.original.as_deref() != current.as_deref() {
                        return Ok(Some((index, current)));
                    }
                }
                self.file.status()?;
                let modified = mutate(&mut self.file.db, change)?;
                if change.action == TableEditAction::Delete {
                    let key = key.ok_or(Failure::Invalid)?;
                    if rows::lookup_key(&self.file.db, &self.owner.shape, &key)?.is_some() {
                        return Err(Failure::Unavailable.into());
                    }
                    keys.push(Some(key));
                } else {
                    let row = modified.ok_or(Failure::Unavailable)?;
                    if !change.matches_result(&row) {
                        return Err(Failure::Invalid.into());
                    }
                    let key: Vec<Value> = self
                        .owner
                        .shape
                        .key
                        .iter()
                        .map(|&i| row[i].clone())
                        .collect();
                    if !key
                        .iter()
                        .zip(&self.owner.shape.key)
                        .all(|(v, &i)| self.owner.shape.key_type(i, v))
                        || rows::lookup_key(&self.file.db, &self.owner.shape, &key)?.as_ref()
                            != Some(&row)
                    {
                        return Err(Failure::Unavailable.into());
                    }
                    keys.push(Some(key));
                }
            }
            self.file.status()?;
            if started.elapsed() >= MAX_TIME {
                return Err(Failure::Limit.into());
            }
            Ok(None)
        })();
        let cleared = clear(&mut self.file.db);
        match attempt.and_then(|result| cleared.map(|()| result)) {
            Ok(None) => match self.file.db.execute_batch("COMMIT").map_err(Error::from) {
                Ok(()) if self.file.db.is_autocommit() && self.file.status().is_ok() => {
                    Ok(BatchApply::Committed)
                }
                Err(error) if !self.file.db.is_autocommit() && rollback(&self.file.db).is_ok() => {
                    Ok(BatchApply::RolledBack(error))
                }
                result => {
                    self.retired = true;
                    Ok(BatchApply::Unknown(
                        result.err().unwrap_or(Failure::File.into()),
                        keys,
                    ))
                }
            },
            result => {
                if let Err(error) = rollback(&self.file.db) {
                    self.retired = true;
                    return Ok(BatchApply::Unknown(error, keys));
                }
                self.file.status()?;
                Ok(match result {
                    Ok(Some((index, current))) => BatchApply::Conflict(index, current),
                    Err(error) => BatchApply::RolledBack(error),
                    Ok(None) => unreachable!(),
                })
            }
        }
    }
}

fn mutate(db: &mut Connection, change: &Change) -> Result<Option<Vec<Value>>> {
    let shape = &change.owner.shape;
    let table = shape.object.name.clone();
    let action = change.action;
    let allowed: Vec<String> = change
        .fields
        .iter()
        .map(|(i, _)| shape.columns[*i].name.clone())
        .collect();
    db.authorizer(Some(move |ctx: AuthContext<'_>| {
        let direct = ctx.database_name == Some("main") && ctx.accessor.is_none();
        let allowed = match ctx.action {
            AuthAction::Update {
                table_name,
                column_name,
            } => {
                direct
                    && action == TableEditAction::Update
                    && table_name == table
                    && allowed.iter().any(|name| name == column_name)
            }
            AuthAction::Insert { table_name } => {
                direct && action == TableEditAction::Insert && table_name == table
            }
            AuthAction::Delete { table_name } => {
                direct && action == TableEditAction::Delete && table_name == table
            }
            AuthAction::Read { .. } | AuthAction::Select | AuthAction::Function { .. } => true,
            _ => false,
        };
        if allowed {
            Authorization::Allow
        } else {
            Authorization::Deny
        }
    }))?;
    let result = (|| {
        let bindings = change
            .bindings()
            .into_iter()
            .map(|(_, v)| v)
            .collect::<Vec<_>>();
        let params = rows::params(&bindings)?;
        if action == TableEditAction::Delete {
            if db.execute(&change.sql, params_from_iter(params))? != 1 {
                return Err(Failure::Unavailable.into());
            }
            return Ok(None);
        }
        let mut statement = db.prepare(&change.sql)?;
        let mut result = statement.query(params_from_iter(params))?;
        let row = result.next()?.ok_or(Failure::Unavailable)?;
        let values = rows::capture(row, shape, &mut (512 * 1024))?
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(Failure::Limit)?;
        if result.next()?.is_some() {
            return Err(Failure::Unavailable.into());
        }
        Ok(Some(values))
    })();
    db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
    result
}

impl Session {
    pub fn verify_changes(
        &self,
        changes: &[Change],
        observed_keys: &[Option<Vec<Value>>],
    ) -> Result<Vec<Option<Option<Vec<Value>>>>> {
        let owner = &changes.first().ok_or(Failure::Invalid)?.owner;
        if !Arc::ptr_eq(&self.loc, &owner.loc)
            || self.id != owner.id
            || changes
                .iter()
                .any(|change| !Arc::ptr_eq(&change.owner, owner))
        {
            return Err(Failure::Invalid.into());
        }
        self.status()?;
        let mut file = Session::admit(self.loc.clone(), self.id, Access::ReadOnly)?;
        setup(&mut file)?;
        let result = read(&mut file, |db| {
            owner.shape.validate(db)?;
            changes
                .iter()
                .enumerate()
                .map(|(i, change)| {
                    let fallback = change.key();
                    let key = observed_keys
                        .get(i)
                        .and_then(Option::as_deref)
                        .or(fallback.as_deref());
                    key.map(|key| rows::lookup_key(db, &owner.shape, key))
                        .transpose()
                })
                .collect()
        })?;
        file.close()?;
        self.status()?;
        Ok(result)
    }
}
