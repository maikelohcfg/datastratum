use super::{
    MysqlConnection, Res, Source, TableError, TableFailure, TablePage, bounded, command,
    grid::{bounded_rows, comparison},
    input, quoted,
    rows::{expression, parameter},
    schema::{Kind, Shape},
};
use datastratum_core::{
    MysqlGridChange, MysqlGridFieldEdit, MysqlGridObservation, MysqlTableObservation,
    TableEditAction, Value,
};
use mysql_async::{Conn, Value as Wire, prelude::Queryable};
use std::{collections::HashSet, future::Future};
use uuid::Uuid;

const MAX_CHANGES: usize = 100;
const MAX_BYTES: usize = 1024 * 1024;
type Image = Vec<Option<Value>>;
type Key = Vec<Value>;

#[derive(Clone)]
struct Change {
    id: Uuid,
    original: Option<Image>,
    key: Option<Key>,
    fields: Vec<MysqlGridFieldEdit>,
    delete: bool,
}

impl Change {
    fn action(&self) -> TableEditAction {
        if self.delete {
            TableEditAction::Delete
        } else if self.original.is_some() {
            TableEditAction::Update
        } else {
            TableEditAction::Insert
        }
    }
}

#[derive(Clone)]
pub struct TableGridBatch {
    shape: Shape,
    source: Source,
    changes: Vec<Change>,
}

pub enum TableGridApply {
    Committed {
        affected_rows: usize,
    },
    Conflict {
        id: Uuid,
        current: Res<Option<Image>>,
    },
    Unknown {
        error: TableError,
        evidence: TableGridEvidence,
    },
}

pub struct TableGridEvidence {
    keys: Vec<Option<Key>>,
}

impl TablePage {
    pub fn grid_batch(&self) -> Res<TableGridBatch> {
        if !self.shape.grid_writable() {
            return Err(TableFailure::Invalid.into());
        }
        Ok(TableGridBatch {
            shape: self.shape.clone(),
            source: self.source.clone(),
            changes: vec![],
        })
    }

    pub fn grid_keys(&self) -> &[usize] {
        &self.shape.keys
    }
    pub fn grid_insertable(&self) -> bool {
        self.shape.grid_insertable()
    }
    pub fn grid_deletable(&self) -> bool {
        self.shape.delete
    }
}

impl TableGridBatch {
    pub fn matches_page(&self, page: &TablePage) -> bool {
        self.source == page.source && self.shape.same_definition(&page.shape)
    }

    fn capture(&self, page: &TablePage, index: usize) -> Res<(Key, Image)> {
        if !self.matches_page(page) {
            return Err(TableFailure::Changed.into());
        }
        let row = page.rows.get(index).ok_or(TableFailure::Invalid)?;
        let key = key_of(&self.shape, row).ok_or(TableFailure::Invalid)?;
        Ok((key, row.clone()))
    }

    pub fn update(&mut self, page: &TablePage, row: usize, edit: MysqlGridFieldEdit) -> Res<()> {
        let (key, original) = self.capture(page, row)?;
        let field = self
            .shape
            .fields
            .get(edit.column)
            .filter(|field| {
                field.update
                    && field.primary == 0
                    && !field.generated
                    && field.kind.edit_kind().is_some()
            })
            .ok_or(TableFailure::Invalid)?;
        let value = input::canonical(field, &edit.value).ok_or(TableFailure::Invalid)?;
        let existing = self
            .changes
            .iter()
            .position(|change| change.key.as_ref() == Some(&key));
        let mut change = match existing {
            Some(index) if self.changes[index].delete => return Err(TableFailure::Invalid.into()),
            Some(index) => self.changes[index].clone(),
            None => Change {
                id: Uuid::new_v4(),
                original: Some(original),
                key: Some(key),
                fields: vec![],
                delete: false,
            },
        };
        let before = change
            .original
            .as_ref()
            .and_then(|row| row[edit.column].as_ref())
            .ok_or(TableFailure::Invalid)?;
        change.fields.retain(|field| field.column != edit.column);
        if !values_match(&value, before) {
            change.fields.push(MysqlGridFieldEdit {
                column: edit.column,
                value,
            });
        }
        match (existing, change.fields.is_empty()) {
            (Some(index), true) => {
                self.changes.remove(index);
            }
            (Some(index), false) => self.changes[index] = change,
            (None, false) => self.changes.push(change),
            (None, true) => {}
        }
        self.check_budget()
    }

    pub fn insert(&mut self, fields: Vec<MysqlGridFieldEdit>) -> Res<()> {
        if !self.shape.grid_insertable() || fields.len() > self.shape.fields.len() {
            return Err(TableFailure::Invalid.into());
        }
        let mut included = HashSet::new();
        let fields = fields
            .into_iter()
            .map(|edit| {
                let field = self
                    .shape
                    .fields
                    .get(edit.column)
                    .filter(|field| field.grid_insertable() && included.insert(edit.column))
                    .ok_or(TableFailure::Invalid)?;
                let value = input::canonical(field, &edit.value).ok_or(TableFailure::Invalid)?;
                Ok(MysqlGridFieldEdit {
                    column: edit.column,
                    value,
                })
            })
            .collect::<Res<Vec<_>>>()?;
        if self.shape.fields.iter().enumerate().any(|(index, field)| {
            !included.contains(&index)
                && !field.nullable
                && !field.has_default
                && !field.generated
                && !field.automatic()
        }) {
            return Err(TableFailure::Invalid.into());
        }
        self.changes.push(Change {
            id: Uuid::new_v4(),
            original: None,
            key: None,
            fields,
            delete: false,
        });
        self.check_budget()
    }

    pub fn delete(&mut self, page: &TablePage, rows: Vec<usize>) -> Res<()> {
        if !self.shape.delete || rows.is_empty() || rows.len() > MAX_CHANGES {
            return Err(TableFailure::Invalid.into());
        }
        for index in rows {
            let (key, original) = self.capture(page, index)?;
            if original.iter().any(Option::is_none) {
                return Err(TableFailure::Invalid.into());
            }
            if let Some(change) = self
                .changes
                .iter_mut()
                .find(|change| change.key.as_ref() == Some(&key))
            {
                if change
                    .original
                    .as_ref()
                    .is_none_or(|image| image.iter().any(Option::is_none))
                {
                    return Err(TableFailure::Invalid.into());
                }
                change.delete = true;
            } else {
                self.changes.push(Change {
                    id: Uuid::new_v4(),
                    original: Some(original),
                    key: Some(key),
                    fields: vec![],
                    delete: true,
                });
            }
        }
        self.check_budget()
    }

    pub fn discard(&mut self, id: Uuid, undo_delete: bool) -> Res<()> {
        let index = self
            .changes
            .iter()
            .position(|change| change.id == id)
            .ok_or(TableFailure::Invalid)?;
        let change = &mut self.changes[index];
        if undo_delete && !change.delete {
            return Err(TableFailure::Invalid.into());
        }
        if undo_delete && !change.fields.is_empty() {
            change.delete = false;
        } else {
            self.changes.remove(index);
        }
        Ok(())
    }

    pub fn rebase(&mut self, id: Uuid, current: Image) -> Res<()> {
        let change = self
            .changes
            .iter_mut()
            .find(|change| change.id == id)
            .ok_or(TableFailure::Invalid)?;
        if change.key.is_none()
            || key_of(&self.shape, &current) != change.key
            || change.delete && current.iter().any(Option::is_none)
            || change
                .fields
                .iter()
                .any(|edit| current.get(edit.column).and_then(Option::as_ref).is_none())
        {
            return Err(TableFailure::Changed.into());
        }
        if !change.delete {
            change.fields.retain(|edit| {
                current[edit.column]
                    .as_ref()
                    .is_some_and(|value| !values_match(value, &edit.value))
            });
        }
        change.original = Some(current);
        if !change.delete && change.fields.is_empty() {
            self.changes.retain(|change| change.id != id);
        }
        self.check_budget()
    }

    fn check_budget(&self) -> Res<()> {
        if self.changes.len() > MAX_CHANGES {
            return Err(TableFailure::Limit.into());
        }
        let mut remaining = MAX_BYTES;
        for change in &self.changes {
            let size = serde_json::to_vec(&(&change.original, &change.fields))
                .map_err(|_| TableFailure::Limit)?
                .len();
            remaining = remaining.checked_sub(size).ok_or(TableFailure::Limit)?;
        }
        Ok(())
    }

    pub fn view(&self, reviewed: bool) -> Vec<MysqlGridChange> {
        self.changes
            .iter()
            .map(|change| {
                let (sql, bindings) = if reviewed {
                    let (sql, bindings) = statement(&self.shape, change);
                    (Some(sql), bindings)
                } else {
                    (None, vec![])
                };
                MysqlGridChange {
                    id: change.id.to_string(),
                    action: change.action(),
                    original: change.original.clone(),
                    fields: if change.delete {
                        vec![]
                    } else {
                        change.fields.clone()
                    },
                    sql,
                    bindings,
                }
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

fn values_match(a: &Value, b: &Value) -> bool {
    match (a, b) {
        // MySQL normalizes the stored representation of a native JSON column.
        (Value::Json(a), Value::Json(b)) => {
            let parse = |value: &str| serde_json::from_str::<serde_json::Value>(value).ok();
            a == b || parse(a).zip(parse(b)).is_some_and(|(a, b)| a == b)
        }
        _ => a == b,
    }
}

fn key_of(shape: &Shape, row: &[Option<Value>]) -> Option<Key> {
    if shape.keys.is_empty() {
        return None;
    }
    shape
        .keys
        .iter()
        .map(|&index| {
            row.get(index)?
                .as_ref()
                .filter(|value| **value != Value::Null)
                .cloned()
        })
        .collect()
}

fn key_predicate(shape: &Shape) -> String {
    shape
        .keys
        .iter()
        .map(|&index| {
            let field = &shape.fields[index];
            format!("{} = {}", quoted(&field.name), comparison(field))
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn statement(shape: &Shape, change: &Change) -> (String, Vec<Value>) {
    let path = shape.qualified();
    let bindings = change.fields.iter().map(|edit| edit.value.clone());
    match change.action() {
        TableEditAction::Insert => {
            let fields = change
                .fields
                .iter()
                .map(|edit| quoted(&shape.fields[edit.column].name))
                .collect::<Vec<_>>();
            let parameters = change
                .fields
                .iter()
                .map(|edit| shape.fields[edit.column].kind.bound())
                .collect::<Vec<_>>();
            (
                format!(
                    "INSERT /* datastratum_grid_apply */ INTO {path} ({}) VALUES ({})",
                    fields.join(", "),
                    parameters.join(", ")
                ),
                bindings.collect(),
            )
        }
        TableEditAction::Update => {
            let original = change.original.as_ref().expect("captured update fields");
            let assignments = change
                .fields
                .iter()
                .map(|edit| {
                    let field = &shape.fields[edit.column];
                    format!("{} = {}", quoted(&field.name), field.kind.bound())
                })
                .collect::<Vec<_>>();
            let guards = change
                .fields
                .iter()
                .map(|edit| {
                    let field = &shape.fields[edit.column];
                    let name = quoted(&field.name);
                    let guarded = if matches!(field.kind, Kind::Text | Kind::Enum(_) | Kind::Json) {
                        format!("CAST({name} AS BINARY)")
                    } else {
                        name
                    };
                    format!("{guarded} <=> {}", field.kind.bound())
                })
                .collect::<Vec<_>>();
            (
                format!(
                    "UPDATE /* datastratum_grid_apply */ {path} SET {} WHERE {} AND {}",
                    assignments.join(", "),
                    key_predicate(shape),
                    guards.join(" AND "),
                ),
                bindings
                    .chain(change.key.iter().flatten().cloned())
                    .chain(
                        change
                            .fields
                            .iter()
                            .map(|edit| original[edit.column].clone().expect("captured field")),
                    )
                    .collect(),
            )
        }
        TableEditAction::Delete => (
            format!(
                "DELETE /* datastratum_grid_apply */ FROM {path} WHERE {}",
                key_predicate(shape)
            ),
            change.key.clone().unwrap_or_default(),
        ),
    }
}

async fn lookup(conn: &mut Conn, shape: &Shape, key: &[Value], lock: bool) -> Res<Option<Image>> {
    let columns = shape
        .fields
        .iter()
        .map(expression)
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT /* datastratum_grid_observe */ {columns} FROM {} WHERE {} LIMIT 2{}",
        shape.qualified(),
        key_predicate(shape),
        if lock { " FOR UPDATE" } else { "" }
    );
    let params = key.iter().map(parameter).collect::<Res<Vec<Wire>>>()?;
    let (mut rows, more) = bounded_rows(conn, shape, sql, params, 2).await?;
    if more || rows.len() > 1 {
        return Err(TableFailure::Changed.into());
    }
    Ok(rows.pop())
}

fn matches_original(change: &Change, current: Option<&Image>) -> bool {
    let Some((before, current)) = change.original.as_ref().zip(current) else {
        return false;
    };
    if change.delete {
        return current == before;
    }
    change
        .fields
        .iter()
        .all(|edit| current[edit.column] == before[edit.column])
}

fn matches_proposed(change: &Change, current: Option<&Image>) -> bool {
    if change.delete {
        return current.is_none();
    }
    current.is_some_and(|row| {
        change.fields.iter().all(|edit| {
            row[edit.column]
                .as_ref()
                .is_some_and(|actual| values_match(actual, &edit.value))
        })
    })
}

fn inserted_key(shape: &Shape, change: &Change, generated: u64) -> Option<Key> {
    shape
        .keys
        .iter()
        .map(|&index| {
            let supplied = change.fields.iter().find(|edit| edit.column == index);
            if let Some(edit) = supplied.filter(|edit| edit.value != Value::Null) {
                return Some(edit.value.clone());
            }
            if generated > 0 && shape.fields[index].automatic() {
                return match shape.fields[index].kind {
                    Kind::Signed => Some(Value::Int64(i64::try_from(generated).ok()?.to_string())),
                    Kind::Unsigned => Some(Value::UInt64(generated.to_string())),
                    _ => None,
                };
            }
            None
        })
        .collect()
}

enum Progress {
    All,
    Conflict(usize),
}

impl MysqlConnection {
    pub async fn table_grid_apply<F, V>(
        &mut self,
        batch: &TableGridBatch,
        mut still_current: F,
    ) -> Res<TableGridApply>
    where
        F: FnMut() -> V,
        V: Future<Output = bool>,
    {
        if batch.is_empty() || self.table_source() != batch.source {
            return Err(TableFailure::Changed.into());
        }
        self.table_begin(true).await?;
        let mut keys: Vec<_> = batch
            .changes
            .iter()
            .map(|change| change.key.clone())
            .collect();
        let result = bounded(async {
            let shape = Shape::load(&mut self.conn, &batch.shape.db, &batch.shape.object, self.report.family).await?;
            if !shape.same_definition(&batch.shape) { return Err(TableFailure::Changed.into()); }
            // Prevent a permissive server mode from coercing invalid input or
            // filling omitted required values while still reporting a success.
            self.conn.query_drop("SET SESSION sql_mode=IF(FIND_IN_SET('STRICT_ALL_TABLES',@@sql_mode),@@sql_mode,CONCAT_WS(',',NULLIF(@@sql_mode,''),'STRICT_ALL_TABLES'))").await?;
            for (index, change) in batch.changes.iter().enumerate() {
                if !still_current().await { return Err(TableFailure::Changed.into()); }
                if change.delete && let Some(key) = &change.key {
                    let current = lookup(&mut self.conn, &shape, key, true).await?;
                    if !matches_original(change, current.as_ref()) { return Ok(Progress::Conflict(index)); }
                }
                let (sql, bindings) = statement(&shape, change);
                let params = bindings.iter().map(parameter).collect::<Res<Vec<_>>>()?;
                self.conn.exec_drop(sql, params).await?;
                match self.conn.affected_rows() {
                    1 => {},
                    0 if change.original.is_some() => return Ok(Progress::Conflict(index)),
                    _ => return Err(TableFailure::Changed.into()),
                }
                if change.original.is_none() {
                    keys[index] = inserted_key(&shape, change, self.conn.last_insert_id().unwrap_or(0));
                }
                if let Some(key) = &keys[index] {
                    let current = lookup(&mut self.conn, &shape, key, false).await?;
                    if !matches_proposed(change, current.as_ref()) { return Err(TableFailure::Changed.into()); }
                }
            }
            if !still_current().await { return Err(TableFailure::Changed.into()); }
            Ok(Progress::All)
        }).await;
        let evidence = TableGridEvidence { keys };
        match result {
            Ok(Progress::All) => match command(&mut self.conn, "COMMIT").await {
                Ok(()) => {
                    self.usable = true;
                    Ok(TableGridApply::Committed {
                        affected_rows: batch.changes.len(),
                    })
                }
                Err(error) => Ok(TableGridApply::Unknown { error, evidence }),
            },
            result => {
                if let Err(error) = self.table_rollback().await {
                    return Ok(TableGridApply::Unknown { error, evidence });
                }
                match result {
                    Ok(Progress::Conflict(index)) => {
                        let change = &batch.changes[index];
                        let current = self
                            .grid_observe(batch, &evidence, Some(index))
                            .await
                            .map(|mut rows| rows.pop().and_then(|row| row.current));
                        Ok(TableGridApply::Conflict {
                            id: change.id,
                            current,
                        })
                    }
                    Err(error) => Err(error),
                    Ok(Progress::All) => unreachable!(),
                }
            }
        }
    }

    pub async fn table_grid_verify(
        &mut self,
        batch: &TableGridBatch,
        evidence: &TableGridEvidence,
    ) -> Res<Vec<MysqlGridObservation>> {
        let source = self.table_source();
        if !source.same_target(&batch.source)
            || source.socket == batch.source.socket
            || source.thread == batch.source.thread
        {
            return Err(TableFailure::Changed.into());
        }
        self.grid_observe(batch, evidence, None).await
    }

    async fn grid_observe(
        &mut self,
        batch: &TableGridBatch,
        evidence: &TableGridEvidence,
        only: Option<usize>,
    ) -> Res<Vec<MysqlGridObservation>> {
        self.table_begin(false).await?;
        let result = bounded(async {
            let shape = Shape::load(
                &mut self.conn,
                &batch.shape.db,
                &batch.shape.object,
                self.report.family,
            )
            .await?;
            if !shape.same_definition(&batch.shape) {
                return Err(TableFailure::Changed.into());
            }
            let mut observations = Vec::new();
            for (index, change) in batch.changes.iter().enumerate() {
                if only.is_some_and(|selected| index != selected) {
                    continue;
                }
                let (current, state) = match &evidence.keys[index] {
                    Some(key) => {
                        let current = lookup(&mut self.conn, &shape, key, false).await?;
                        let state = if matches_proposed(change, current.as_ref()) {
                            MysqlTableObservation::Proposed
                        } else if matches_original(change, current.as_ref()) {
                            MysqlTableObservation::Original
                        } else if current.is_some() {
                            MysqlTableObservation::Different
                        } else {
                            MysqlTableObservation::Missing
                        };
                        (current, state)
                    }
                    None => (None, MysqlTableObservation::Unavailable),
                };
                observations.push(MysqlGridObservation {
                    change_id: change.id.to_string(),
                    state,
                    current,
                });
            }
            if serde_json::to_vec(&observations)
                .map_err(|_| TableFailure::Limit)?
                .len()
                > MAX_BYTES
            {
                return Err(TableFailure::Limit.into());
            }
            Ok(observations)
        })
        .await;
        self.table_rollback().await?;
        result
    }
}
