//! Reviewed edits run only in the process holding the writable DuckDB connection.
use super::*;
pub use datastratum_core::{
    DuckdbWriteApplied as Applied, DuckdbWriteChange as Change, DuckdbWritePlan as Plan,
};
use datastratum_core::{Row, TableEditAction, TableReviewParameter, TableReviewStatement};
use serde_json::Value as Json;

struct Shape {
    schema: String,
    table: String,
    from: String,
    definition: String,
    columns: Vec<Column>,
    key: Vec<i16>,
}

struct Statement {
    info: TableReviewStatement,
    values: Vec<Value>,
    key: Vec<Value>,
}

impl Statement {
    fn proposed(&self, engine: &Engine, shape: &Shape, change: &Change) -> Result<Row> {
        if change.fields.is_empty() {
            return Ok(Vec::new());
        }
        let columns = change
            .fields
            .iter()
            .map(|field| get(&shape.columns, field.column).cloned())
            .collect::<Result<Vec<_>>>()?;
        let casts = columns
            .iter()
            .map(|col| {
                let native = cast_type(&col.native_type).ok_or(Kind::Invalid)?;
                Ok(format!("CAST(? AS {native})"))
            })
            .collect::<Result<Vec<_>>>()?;
        let sql = format!("SELECT {}", casts.join(", "));
        let projected = preview::bounded_grid_projection(
            engine,
            &sql,
            columns,
            1,
            256 * 1024,
            &self.values[..casts.len()],
        )?;
        if projected.limited {
            return Err(Kind::Limit.into());
        }
        projected
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| Kind::Invalid.into())
    }
}

impl Session {
    pub(super) fn grid_definition(&self, table: &Table) -> Result<String> {
        self.edit_shape(&table.schema, &table.name)
            .map(|shape| shape.definition)
    }

    fn edit_shape(&self, schema: &str, name: &str) -> Result<Shape> {
        let table = self
            .tables
            .iter()
            .chain(&self.data_tables)
            .find(|table| table.schema == schema && table.name == name)
            .ok_or(Kind::Stale)?;
        let relation =
            self.resolve_relation_bounded(&self.engine, Some(table), super::COLUMN_LIMIT)?;
        let key = primary_key(&self.engine, table, &relation.columns)?;
        if relation.limited
            || key.is_empty()
            || relation
                .columns
                .iter()
                .any(|c| cast_type(&c.native_type).is_none())
        {
            return Err(Kind::Permission.into());
        }
        let (definition, clipped) = self.engine.strings(&format!(
            "SELECT sql::VARCHAR FROM system.main.duckdb_tables() WHERE database_oid={} AND schema_oid={} AND table_oid={}",
            table.database_id, table.schema_id, table.id
        ), 1, 1, 64 * 1024)?;
        if clipped {
            return Err(Kind::Limit.into());
        }
        let definition = definition
            .into_iter()
            .flatten()
            .flatten()
            .next()
            .ok_or(Kind::Stale)?;
        Ok(Shape {
            schema: schema.into(),
            table: name.into(),
            from: relation.from,
            definition,
            columns: relation.columns,
            key,
        })
    }

    pub fn review_grid(
        &self,
        table: &str,
        changes: &[Change],
    ) -> Result<(Plan, Vec<TableReviewStatement>)> {
        self.review_grid_relation("main", table, changes)
    }

    pub fn review_grid_relation(
        &self,
        schema: &str,
        table: &str,
        changes: &[Change],
    ) -> Result<(Plan, Vec<TableReviewStatement>)> {
        self.status()?;
        let result = self.engine.read(|| {
            let shape = self.edit_shape(schema, table)?;
            let statements = shape.statements(changes)?;
            for (statement, change) in statements.iter().zip(changes) {
                statement.proposed(&self.engine, &shape, change)?;
            }
            let plan = Plan {
                schema: shape.schema,
                table: shape.table,
                definition: shape.definition,
                changes: changes.to_vec(),
            };
            Ok((
                plan,
                statements
                    .into_iter()
                    .map(|statement| statement.info)
                    .collect(),
            ))
        });
        self.status()?;
        result
    }

    pub fn verify_grid(&self, plan: &Plan) -> Result<Vec<Option<Row>>> {
        self.status()?;
        let result = self.engine.read(|| {
            let shape = self.edit_shape(&plan.schema, &plan.table)?;
            if shape.definition != plan.definition {
                return Err(Kind::Changed.into());
            }
            shape
                .statements(&plan.changes)?
                .iter()
                .map(|statement| shape.lookup(&self.engine, &statement.key))
                .collect()
        });
        self.status()?;
        result
    }

    pub fn apply_grid(&self, plan: &Plan) -> Result<Applied> {
        if !self.writable {
            return Err(Kind::Permission.into());
        }
        self.status()?;
        self.engine.execute("BEGIN TRANSACTION")?;
        let sent = self.engine.timed(|| {
            let shape = self.edit_shape(&plan.schema, &plan.table)?;
            if shape.definition != plan.definition {
                return Err(Kind::Changed.into());
            }
            let statements = shape.statements(&plan.changes)?;
            for (index, (statement, change)) in statements.iter().zip(&plan.changes).enumerate() {
                let current = shape.lookup(&self.engine, &statement.key)?;
                if current != change.original {
                    return Ok(Some((index, current)));
                }
                let proposed = statement.proposed(&self.engine, &shape, change)?;
                self.status()?;
                if self
                    .engine
                    .changed(&statement.info.sql, &statement.values)?
                    != 1
                {
                    return Err(Kind::Unavailable.into());
                }
                let found = shape.lookup(&self.engine, &statement.key)?;
                if found.is_some() == (change.action == TableEditAction::Delete) {
                    return Err(Kind::Unavailable.into());
                }
                if let Some(found) = found {
                    let mut expected = change.original.clone().unwrap_or_else(|| found.clone());
                    for (field, value) in change.fields.iter().zip(proposed) {
                        expected[field.column as usize] = value;
                    }
                    if found != expected {
                        return Err(Kind::Unavailable.into());
                    }
                }
            }
            self.status()?;
            Ok(None)
        });
        if matches!(sent, Ok(None)) {
            return match self.engine.execute("COMMIT") {
                Ok(()) if self.status().is_ok() => Ok(Applied::Committed),
                Ok(()) => Ok(Applied::Unknown {
                    native_type: None,
                    message: "The selected file identity changed near commit.".into(),
                }),
                Err(error) => {
                    let message = error.to_string();
                    if self.engine.execute("ROLLBACK").is_ok() {
                        Ok(Applied::RolledBack {
                            native_type: error.native_type,
                            message,
                        })
                    } else {
                        Ok(Applied::Unknown {
                            native_type: error.native_type,
                            message,
                        })
                    }
                }
            };
        }
        if let Err(error) = self.engine.execute("ROLLBACK") {
            let message = error.to_string();
            return Ok(Applied::Unknown {
                native_type: error.native_type,
                message,
            });
        }
        Ok(match sent {
            Ok(Some((index, current))) => Applied::Conflict { index, current },
            Err(error) => {
                let message = error.to_string();
                Applied::RolledBack {
                    native_type: error.native_type,
                    message,
                }
            }
            Ok(None) => unreachable!(),
        })
    }
}

impl Shape {
    fn statements(&self, changes: &[Change]) -> Result<Vec<Statement>> {
        if changes.is_empty()
            || changes.len() > 32
            || serde_json::to_vec(changes)
                .map_err(|_| Kind::Invalid)?
                .len()
                > 384 * 1024
        {
            return Err(Kind::Limit.into());
        }
        let mut keys = HashSet::new();
        changes
            .iter()
            .map(|change| {
                let statement = self.statement(change)?;
                let key = serde_json::to_vec(&statement.key).map_err(|_| Kind::Invalid)?;
                if !keys.insert(key) {
                    return Err(Kind::Invalid.into());
                }
                Ok(statement)
            })
            .collect()
    }

    fn statement(&self, change: &Change) -> Result<Statement> {
        let original = change.original.as_ref();
        if original.is_some_and(|row| row.len() != self.columns.len())
            || original.is_none() != (change.action == TableEditAction::Insert)
            || change.fields.len() > self.columns.len()
        {
            return Err(Kind::Invalid.into());
        }
        let mut field_indices = HashSet::new();
        let mut arguments = Vec::new();
        let mut values = Vec::new();
        let mut parameters = Vec::new();
        for field in &change.fields {
            let column = get(&self.columns, field.column)?;
            if !field_indices.insert(field.column)
                || change.action == TableEditAction::Update && self.key.contains(&field.column)
            {
                return Err(Kind::Permission.into());
            }
            let cast = cast_type(&column.native_type).ok_or(Kind::Invalid)?;
            let value = user_value(cast, field.value.as_deref())?;
            values.push(value);
            parameters.push(TableReviewParameter {
                label: column.name.clone(),
                native_type: cast.into(),
                value: field.value.clone(),
            });
            arguments.push((identifier(&column.name), format!("CAST(? AS {cast})")));
        }
        let key = self
            .key
            .iter()
            .map(|&i| {
                let col = get(&self.columns, i)?;
                let value = if let Some(original) = original {
                    original[i as usize].clone()
                } else {
                    let field = change
                        .fields
                        .iter()
                        .find(|f| f.column == i)
                        .ok_or(Kind::Invalid)?;
                    user_value(&col.native_type, field.value.as_deref())?
                };
                if matches!(value, Value::Null) {
                    return Err(Kind::Invalid.into());
                }
                Ok(value)
            })
            .collect::<Result<Vec<_>>>()?;
        let sql = match change.action {
            TableEditAction::Insert if !arguments.is_empty() => {
                format!(
                    "INSERT INTO {} ({}) VALUES ({})",
                    self.from,
                    arguments
                        .iter()
                        .map(|(name, _)| name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    arguments
                        .iter()
                        .map(|(_, sql)| sql.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            TableEditAction::Update if !arguments.is_empty() => {
                format!(
                    "UPDATE {} SET {} WHERE {}",
                    self.from,
                    arguments
                        .iter()
                        .map(|(name, sql)| format!("{name} = {sql}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                    self.predicate()?
                )
            }
            TableEditAction::Delete if arguments.is_empty() => {
                format!("DELETE FROM {} WHERE {}", self.from, self.predicate()?)
            }
            _ => return Err(Kind::Invalid.into()),
        };
        if change.action != TableEditAction::Insert {
            for (&i, value) in self.key.iter().zip(&key) {
                let column = get(&self.columns, i)?;
                parameters.push(TableReviewParameter {
                    label: column.name.clone(),
                    native_type: column.native_type.clone(),
                    value: Some(text(value)?),
                });
            }
            values.extend(key.iter().cloned());
        }
        Ok(Statement {
            info: TableReviewStatement {
                change_id: change.id.clone(),
                sql,
                parameters,
            },
            values,
            key,
        })
    }

    fn predicate(&self) -> Result<String> {
        self.key
            .iter()
            .map(|&i| {
                let column = get(&self.columns, i)?;
                let cast = cast_type(&column.native_type).ok_or(Kind::Invalid)?;
                Ok(format!("{} = CAST(? AS {cast})", identifier(&column.name)))
            })
            .collect::<Result<Vec<_>>>()
            .map(|parts| parts.join(" AND "))
    }

    fn lookup(&self, engine: &Engine, key: &[Value]) -> Result<Option<Row>> {
        let projection = self
            .columns
            .iter()
            .map(|c| identifier(&c.name))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {projection} FROM {} WHERE {} LIMIT 2",
            self.from,
            self.predicate()?
        );
        let page = preview::bounded_grid_projection(
            engine,
            &sql,
            self.columns.clone(),
            2,
            256 * 1024,
            key,
        )?;
        if page.limited || page.rows.len() > 1 {
            return Err(Kind::Limit.into());
        }
        Ok(page.rows.into_iter().next())
    }
}

fn user_value(native: &str, value: Option<&str>) -> Result<Value> {
    let Some(value) = value else {
        return Ok(Value::Null);
    };
    if value.len() > 8192 {
        return Err(Kind::Limit.into());
    }
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|digit| digit.is_ascii_digit());
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    if (native.ends_with("INT")
        || native == "BIGNUM"
        || native == "INTEGER"
        || native == "UINTEGER")
        && !digits(unsigned)
    {
        return Err(Kind::Invalid.into());
    }
    if let Some(decimal) = native
        .strip_prefix("DECIMAL(")
        .and_then(|v| v.strip_suffix(')'))
    {
        let (_, scale) = decimal.split_once(',').ok_or(Kind::Invalid)?;
        let scale = scale.parse::<usize>().map_err(|_| Kind::Invalid)?;
        let (integer, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        if !(digits(integer) || integer.is_empty() && digits(fraction))
            || (!fraction.is_empty()
                && (!digits(fraction) || fraction.trim_end_matches('0').len() > scale))
        {
            return Err(Kind::Invalid.into());
        }
    }
    if native == "BLOB" {
        let bytes = value.strip_prefix("\\x").unwrap_or(value).as_bytes();
        if !bytes.len().is_multiple_of(2) {
            return Err(Kind::Invalid.into());
        }
        let bytes = bytes
            .chunks_exact(2)
            .map(|pair| {
                let text = std::str::from_utf8(pair).map_err(|_| Kind::Invalid)?;
                u8::from_str_radix(text, 16).map_err(|_| Kind::Invalid)
            })
            .collect::<std::result::Result<_, _>>()?;
        Ok(Value::Bytes(bytes))
    } else {
        Ok(Value::Text(value.into()))
    }
}

fn text(value: &Value) -> Result<String> {
    Ok(
        match serde_json::to_value(value)
            .map_err(|_| Kind::Invalid)?
            .get("value")
        {
            Some(Json::String(text)) => text.clone(),
            Some(Json::Bool(value)) => value.to_string(),
            Some(Json::Array(_)) if matches!(value, Value::Bytes(_)) => {
                let Value::Bytes(bytes) = value else {
                    unreachable!()
                };
                bytes.iter().map(|b| format!("{b:02x}")).collect()
            }
            _ => return Err(Kind::Invalid.into()),
        },
    )
}
