use super::{
    GRID_COLUMN_LIMIT, GRID_EDIT_LIMIT, GridTable, READ_TIMEOUT, RowBudget, Statement, meta, quote,
    select_projected_rows, select_rows,
};
use crate::{Error, Kind, Session, Tds, net::Budget, observe};
use datastratum_core::{
    MovementRowDisposition, MovementWriteMode, Row, TableApplyState, TableEditRequest,
    TableFieldEdit, TableReviewStatement, Value, movement_inline_bytes,
};
use futures_util::TryStreamExt;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::time::timeout;

const DRAFT_BYTES: usize = 512 * 1024;

pub struct GridPlan {
    table: GridTable,
    changes: Vec<Change>,
    movement_mode: MovementWriteMode,
    row_budget: RowBudget,
}

struct Change {
    id: String,
    original: Option<Row>,
    delete: bool,
    write: Statement,
    expected: Option<Vec<(usize, Value)>>,
    movement_key: Option<Row>,
    movement_update: Option<Statement>,
}

pub struct GridApply {
    pub state: TableApplyState,
    pub affected_rows: u32,
    pub error: Option<Error>,
    pub verification: Option<VerificationPlan>,
}

pub struct VerificationPlan {
    table: GridTable,
    rows: Vec<(Row, Option<Row>)>,
    row_budget: RowBudget,
}

#[derive(Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerGridVerification")]
pub struct GridVerification {
    pub matching: u32,
    pub missing: u32,
    pub differing: u32,
    pub spid: i32,
}

impl GridPlan {
    pub fn new(
        table: &GridTable,
        rows: &HashMap<String, Row>,
        requests: &[TableEditRequest],
    ) -> Result<Self, Error> {
        if table.key.is_empty() || !(1..=GRID_EDIT_LIMIT).contains(&requests.len()) {
            return Err(Error::new(Kind::Invalid));
        }
        let mut changes = Vec::with_capacity(requests.len());
        let mut ids = HashSet::new();
        let mut written_bytes = 0;
        for request in requests {
            let address = table.address();
            let mut write = Statement::new("");
            let (id, original, delete, sql) = match request {
                TableEditRequest::Insert {
                    change_id,
                    fields,
                    default_values,
                } if table.can_insert && (*default_values == fields.is_empty()) => {
                    let (fields, values) =
                        build_fields(table, fields, &mut write, false, &mut written_bytes)?;
                    let (declare, output, select) = insert_keys(table)?;
                    let insert = if fields.is_empty() {
                        format!("INSERT INTO {address} {output} DEFAULT VALUES;")
                    } else {
                        format!(
                            "INSERT INTO {address} ({}) {output} VALUES ({});",
                            fields.join(", "),
                            values.join(", ")
                        )
                    };
                    (
                        change_id,
                        None,
                        false,
                        format!("{declare}\n{insert}\n{select}"),
                    )
                }
                TableEditRequest::Update { row_id, fields }
                    if table.can_update && !fields.is_empty() =>
                {
                    let row = captured_row(table, rows, row_id)?;
                    let (fields, values) =
                        build_fields(table, fields, &mut write, true, &mut written_bytes)?;
                    let sets = fields
                        .into_iter()
                        .zip(values)
                        .map(|(field, value)| format!("{field} = {value}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let condition = key_condition(table, &mut write, &key_values(table, row))?;
                    (
                        row_id,
                        Some(row.clone()),
                        false,
                        format!(
                            "UPDATE {address} SET {sets} WHERE {condition};\nSELECT CONVERT(int,@@ROWCOUNT);"
                        ),
                    )
                }
                TableEditRequest::Delete { row_id } if table.can_delete => {
                    let row = captured_row(table, rows, row_id)?;
                    let condition = key_condition(table, &mut write, &key_values(table, row))?;
                    (
                        row_id,
                        Some(row.clone()),
                        true,
                        format!(
                            "DELETE FROM {address} WHERE {condition};\nSELECT CONVERT(int,@@ROWCOUNT);"
                        ),
                    )
                }
                _ => return Err(Error::new(Kind::Invalid)),
            };
            if id.is_empty() || id.len() > 64 || !ids.insert(id) {
                return Err(Error::new(Kind::Invalid));
            }
            write.finalize(sql);
            changes.push(Change {
                id: id.clone(),
                original,
                delete,
                write,
                expected: None,
                movement_key: None,
                movement_update: None,
            });
        }
        Ok(Self {
            table: table.clone(),
            changes,
            movement_mode: MovementWriteMode::Append,
            row_budget: RowBudget::Encoded,
        })
    }

    pub fn movement(table: &GridTable, columns: &[String], rows: &[Row]) -> Result<Self, Error> {
        Self::movement_keyed(table, columns, rows, MovementWriteMode::Append)
    }

    pub fn movement_keyed(
        table: &GridTable,
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Result<Self, Error> {
        use MovementWriteMode::{Append, UpdateOnly, Upsert};
        if (mode != UpdateOnly && !table.can_insert)
            || (matches!(mode, UpdateOnly | Upsert) && !table.can_update)
            || table.key.is_empty()
            || !(1..=256).contains(&rows.len())
        {
            return Err(Error::new(Kind::Invalid));
        }
        // Movement pages stay native. The decimal-array JSON representation of
        // binary data is not part of their write-plan memory budget.
        let bytes = movement_inline_bytes(rows.iter().flatten());
        if bytes.is_none_or(|bytes| bytes > super::BYTE_LIMIT) {
            return Err(Error::new(Kind::Limit));
        }
        let indexes = super::movement::mapped_columns(table, columns)?;
        let key_positions = table
            .key
            .iter()
            .map(|index| {
                indexes
                    .iter()
                    .position(|candidate| candidate == index)
                    .ok_or_else(|| Error::new(Kind::Invalid))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let insert = if mode == UpdateOnly {
            None
        } else {
            Some(insert_keys(table)?)
        };
        let names = columns
            .iter()
            .map(|name| quote(name))
            .collect::<Vec<_>>()
            .join(", ");
        let address = table.address();
        let mut changes = Vec::with_capacity(rows.len());
        for (position, row) in rows.iter().enumerate() {
            if row.len() != indexes.len() {
                return Err(Error::new(Kind::Invalid));
            }
            let mut write = Statement::new("");
            let mut parameters = Vec::with_capacity(indexes.len());
            let mut expected = Vec::with_capacity(indexes.len());
            let mut update = Statement::new("");
            let mut assignments = Vec::new();
            for (&index, value) in indexes.iter().zip(row) {
                let column = &table.columns[index];
                if insert.is_some() {
                    if !column.writable() {
                        return Err(Error::new(Kind::Invalid));
                    }
                    parameters.push(write.typed(column, value, false)?);
                }
                if matches!(mode, UpdateOnly | Upsert) && !table.key.contains(&index) {
                    if !column.writable() {
                        return Err(Error::new(Kind::Invalid));
                    }
                    let parameter = update.typed(column, value, false)?;
                    assignments.push(format!("{} = {parameter}", quote(&column.name)));
                }
                expected.push((index, value.clone()));
            }
            let key = key_positions
                .iter()
                .map(|&i| row[i].clone())
                .collect::<Row>();
            if key.contains(&Value::Null) {
                return Err(Error::new(Kind::Invalid));
            }
            if let Some((declare, output, select)) = &insert {
                write.finalize(format!(
                    "{declare}\nINSERT INTO {address} ({names}) {output} VALUES ({});\n{select}",
                    parameters.join(", ")
                ));
            }
            let movement_update = if assignments.is_empty() {
                None
            } else {
                let condition = key_condition(table, &mut update, &key)?;
                update.finalize(format!(
                    "UPDATE {address} SET {} WHERE {condition};\nSELECT CONVERT(int,@@ROWCOUNT);",
                    assignments.join(", ")
                ));
                Some(update)
            };
            changes.push(Change {
                id: position.to_string(),
                original: None,
                delete: false,
                write,
                expected: Some(expected),
                movement_key: (mode != Append).then_some(key),
                movement_update,
            });
        }
        Ok(Self {
            table: table.clone(),
            changes,
            movement_mode: mode,
            row_budget: RowBudget::Decoded,
        })
    }

    pub fn statements(&self) -> Vec<TableReviewStatement> {
        self.changes
            .iter()
            .map(|change| TableReviewStatement {
                change_id: change.id.clone(),
                sql: change.write.sql.clone(),
                parameters: change
                    .write
                    .bindings
                    .iter()
                    .map(|param| param.detail.clone())
                    .collect(),
            })
            .collect()
    }
}

impl Session {
    pub async fn grid_apply(&mut self, plan: &GridPlan) -> GridApply {
        self.grid_apply_keyed(plan).await.0
    }

    pub async fn grid_apply_keyed(
        &mut self,
        plan: &GridPlan,
    ) -> (GridApply, Vec<MovementRowDisposition>) {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{Append, InsertMissing, UpdateOnly};
        let table = &plan.table;
        let mut dispositions = Vec::with_capacity(plan.changes.len());
        let mut client = match self.grid_client() {
            Ok(client) => client,
            Err(error) => {
                return (
                    GridApply {
                        state: TableApplyState::Rejected,
                        affected_rows: 0,
                        error: Some(error),
                        verification: None,
                    },
                    dispositions,
                );
            }
        };
        let mut verification = None;
        let mut writes = false;
        let mut commit = false;
        let work = timeout(READ_TIMEOUT, async {
            // Keep rollback explicit when an ordinary DML statement fails.
            control(
                &mut client,
                &self.budget,
                "SET XACT_ABORT OFF; SET NOCOUNT ON; BEGIN TRANSACTION;",
            )
            .await?;
            // The serializable read keeps a table/key-range lock until the batch ends.
            // Verify the catalog after acquiring it, before dispatching any writes.
            let pin = Statement::new(format!(
                "SELECT TOP (1) CONVERT(int,1) FROM {} WITH (HOLDLOCK)",
                table.address()
            ));
            select_rows(&mut client, &self.budget, &pin, 1).await?;
            if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            let mut keys = Vec::with_capacity(plan.changes.len());
            for change in &plan.changes {
                let mut write = &change.write;
                let mut existing = change.original.is_some();
                if let Some(key) = &change.movement_key {
                    let current =
                        observe_row(&mut client, &self.budget, table, key, true, plan.row_budget)
                            .await?;
                    existing = current.is_some();
                    let disposition = match (plan.movement_mode, existing, &change.movement_update)
                    {
                        (InsertMissing, true, _) | (UpdateOnly, false, _) | (_, true, None) => {
                            Skipped
                        }
                        (_, true, Some(update)) => {
                            write = update;
                            let stored_key =
                                key_values(table, current.as_ref().expect("existing row"));
                            keys.push((stored_key, false, change, true));
                            Updated
                        }
                        (_, false, _) => Inserted,
                    };
                    dispositions.push(disposition);
                    if disposition == Skipped {
                        continue;
                    }
                }
                if let Some(original) = &change.original {
                    let key = key_values(table, original);
                    let current = observe_row(
                        &mut client,
                        &self.budget,
                        table,
                        &key,
                        true,
                        plan.row_budget,
                    )
                    .await?;
                    if !current
                        .as_ref()
                        .is_some_and(|row| unchanged(table, original, row))
                    {
                        return Ok(TableApplyState::Conflict);
                    }
                    keys.push((key, change.delete, change, false));
                }
                writes = true;
                let output = select_rows(&mut client, &self.budget, write, 2).await?;
                self.budget.reset(crate::PROBE_LIMIT);
                let (identity, transaction) = observe(&mut client).await?;
                if identity != self.identity || transaction.depth != 1 || transaction.state != 1 {
                    return Err(Error::new(Kind::OutcomeUnknown));
                }
                if output.limited || output.rows.len() != 1 {
                    return Err(Error::new(Kind::Connection));
                }
                if existing {
                    if output.rows[0].as_slice() != [Value::Int64("1".into())] {
                        return Ok(TableApplyState::Conflict);
                    }
                } else {
                    let key = output.rows.into_iter().next().expect("one key returned");
                    if key.len() != table.key.len() || key.contains(&Value::Null) {
                        return Err(Error::new(Kind::UnsupportedType));
                    }
                    keys.push((key, false, change, false));
                }
            }
            let mut observed_rows = Vec::with_capacity(keys.len());
            let mut bytes = 0usize;
            for (key, deleted, change, movement_update) in keys {
                let observed = observe_row(
                    &mut client,
                    &self.budget,
                    table,
                    &key,
                    true,
                    plan.row_budget,
                )
                .await?;
                if deleted != observed.is_none() {
                    // A trigger changed the reviewed row identity or resurrected a deleted key.
                    return Ok(TableApplyState::Conflict);
                }
                if let Some(expected) = &change.expected
                    && !observed.as_ref().is_some_and(|row| {
                        if movement_update {
                            key_values(table, row) == key
                                && super::movement::matches_cells(
                                    row,
                                    expected
                                        .iter()
                                        .filter(|(index, _)| !table.key.contains(index)),
                                )
                        } else {
                            super::movement::matches_cells(row, expected)
                        }
                    })
                {
                    return Ok(TableApplyState::Conflict);
                }
                let observed_bytes = match plan.row_budget {
                    RowBudget::Encoded => serde_json::to_vec(&(&key, &observed))
                        .map_err(|_| Error::new(Kind::Limit))?
                        .len(),
                    RowBudget::Decoded => {
                        movement_inline_bytes(key.iter().chain(observed.iter().flatten()))
                            .unwrap_or(usize::MAX)
                    }
                };
                bytes = bytes.saturating_add(observed_bytes);
                if bytes > super::BYTE_LIMIT {
                    return Err(Error::new(Kind::Limit));
                }
                observed_rows.push((key, observed));
            }
            verification = Some(VerificationPlan {
                table: table.clone(),
                rows: observed_rows,
                row_budget: plan.row_budget,
            });
            commit = true;
            control(&mut client, &self.budget, "COMMIT TRANSACTION;").await?;
            Ok(TableApplyState::Committed)
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        let (mut state, mut error) = match work {
            Ok(state) => (state, None),
            Err(error) => (TableApplyState::RolledBack, Some(error)),
        };
        // A trigger can end the transaction itself. An idle session in that
        // situation does not establish that the reviewed work rolled back.
        let write_outcome_unknown = writes
            && error.as_ref().is_some_and(|error| {
                error.kind == Kind::OutcomeUnknown || matches!(error.number, Some(266 | 3609))
            });
        if state != TableApplyState::Committed && (commit || write_outcome_unknown) {
            state = TableApplyState::CommitUnknown;
        } else {
            let settled = timeout(Duration::from_secs(3), async {
                let mut rolled_back = false;
                if state != TableApplyState::Committed {
                    // An idle session cannot confirm rollback after a write.
                    self.budget.reset(crate::PROBE_LIMIT);
                    let (identity, before) = observe(&mut client).await?;
                    if identity != self.identity {
                        return Err(Error::new(Kind::TargetChanged));
                    }
                    if before.depth > 0 {
                        control(&mut client, &self.budget, "ROLLBACK TRANSACTION;").await?;
                        rolled_back = true;
                    }
                }
                self.budget.reset(crate::PROBE_LIMIT);
                let (identity, transaction) = observe(&mut client).await?;
                if identity != self.identity || transaction.depth != 0 {
                    return Err(Error::new(Kind::TargetChanged));
                }
                Ok((transaction, rolled_back))
            })
            .await;
            if let Ok(Ok((transaction, rolled_back))) = settled {
                self.transaction = transaction;
                if writes && state != TableApplyState::Committed && !rolled_back {
                    state = TableApplyState::CommitUnknown;
                } else if !matches!(
                    error,
                    Some(Error {
                        kind: Kind::TargetChanged | Kind::Connection | Kind::TimedOut,
                        ..
                    })
                ) {
                    self.client = Some(client);
                }
            } else if writes && state != TableApplyState::Committed {
                state = TableApplyState::CommitUnknown;
            }
        }
        if let Some(error) = &mut error {
            error.connection_retired = self.client.is_none();
            error.may_have_effects = state == TableApplyState::CommitUnknown;
            error.transaction = self.transaction();
        }
        let affected_rows = if state != TableApplyState::Committed {
            dispositions.clear();
            0
        } else if plan.movement_mode == Append {
            plan.changes.len() as u32
        } else {
            dispositions.iter().filter(|&&item| item != Skipped).count() as u32
        };
        (
            GridApply {
                state,
                affected_rows,
                error,
                verification: if state == TableApplyState::CommitUnknown {
                    verification
                } else {
                    None
                },
            },
            dispositions,
        )
    }

    pub async fn grid_verify(
        &mut self,
        plan: &VerificationPlan,
    ) -> Result<GridVerification, Error> {
        let table = &plan.table;
        let mut client = self.grid_client()?;
        let result = timeout(READ_TIMEOUT, async {
            if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            let mut evidence = GridVerification {
                matching: 0,
                missing: 0,
                differing: 0,
                spid: self.identity.spid,
            };
            for (key, expected) in &plan.rows {
                let current = observe_row(
                    &mut client,
                    &self.budget,
                    table,
                    key,
                    false,
                    plan.row_budget,
                )
                .await?;
                if &current == expected {
                    evidence.matching += 1;
                } else if current.is_none() {
                    evidence.missing += 1;
                } else {
                    evidence.differing += 1;
                }
            }
            if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            Ok(evidence)
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        self.settled_read(client, result).await
    }
}

fn captured_row<'a>(
    table: &GridTable,
    rows: &'a HashMap<String, Row>,
    id: &str,
) -> Result<&'a Row, Error> {
    rows.get(id)
        .filter(|row| row.len() == table.columns.len())
        .ok_or_else(|| Error::new(Kind::Invalid))
}

pub(super) async fn control(client: &mut Tds, budget: &Budget, sql: &str) -> Result<(), Error> {
    budget.reset(crate::PROBE_LIMIT);
    let mut stream = client.simple_query(sql).await?;
    while stream.try_next().await?.is_some() {}
    Ok(())
}

pub(super) async fn observe_row(
    client: &mut Tds,
    budget: &Budget,
    table: &GridTable,
    key: &Row,
    lock: bool,
    row_budget: RowBudget,
) -> Result<Option<Row>, Error> {
    let mut statement = Statement::new("");
    let condition = key_condition(table, &mut statement, key)?;
    let hint = if lock { " WITH (UPDLOCK,HOLDLOCK)" } else { "" };
    statement.sql = format!(
        "SELECT TOP (2) {} FROM {}{hint} WHERE {condition}",
        table.projection(),
        table.address()
    );
    let result =
        select_projected_rows(client, budget, &statement, 2, GRID_COLUMN_LIMIT, row_budget).await?;
    if result.limited || result.rows.len() > 1 {
        return Err(Error::new(Kind::Limit));
    }
    Ok(result.rows.into_iter().next())
}

fn unchanged(table: &GridTable, original: &Row, current: &Row) -> bool {
    if let Some(index) = table.rowversion {
        original[index] == current[index]
            && table
                .key
                .iter()
                .all(|&column| original[column] == current[column])
    } else {
        original == current
    }
}

fn key_values(table: &GridTable, row: &Row) -> Row {
    table.key.iter().map(|&index| row[index].clone()).collect()
}

pub(super) fn key_condition(
    table: &GridTable,
    statement: &mut Statement,
    key: &Row,
) -> Result<String, Error> {
    if key.len() != table.key.len() || key.is_empty() || key.contains(&Value::Null) {
        return Err(Error::new(Kind::Invalid));
    }
    table
        .key
        .iter()
        .zip(key)
        .map(|(&index, value)| {
            let column = &table.columns[index];
            let parameter = statement.typed(column, value, true)?;
            Ok(format!("{} = {parameter}", quote(&column.name)))
        })
        .collect::<Result<Vec<_>, Error>>()
        .map(|terms| terms.join(" AND "))
}

fn insert_keys(table: &GridTable) -> Result<(String, String, String), Error> {
    let mut declaration = Vec::new();
    let mut output = Vec::new();
    let mut select = Vec::new();
    for (n, &index) in table.key.iter().enumerate() {
        let column = &table.columns[index];
        let alias = format!("[Key{n}]");
        let native = column
            .declaration()
            .ok_or_else(|| Error::new(Kind::UnsupportedType))?;
        declaration.push(format!("{alias} {native}"));
        output.push(format!("inserted.{}", quote(&column.name)));
        select.push(match column.ty.as_str() {
            "money" => format!("CONVERT(decimal(19,4),{alias})"),
            "smallmoney" => format!("CONVERT(decimal(10,4),{alias})"),
            _ => alias,
        });
    }
    Ok((
        format!(
            "DECLARE @DataStratumKeys TABLE ({});",
            declaration.join(", ")
        ),
        format!("OUTPUT {} INTO @DataStratumKeys", output.join(", ")),
        format!("SELECT {} FROM @DataStratumKeys;", select.join(", ")),
    ))
}

fn build_fields(
    table: &GridTable,
    fields: &[TableFieldEdit],
    statement: &mut Statement,
    update: bool,
    bytes: &mut usize,
) -> Result<(Vec<String>, Vec<String>), Error> {
    if fields.len() > table.columns.len() {
        return Err(Error::new(Kind::Invalid));
    }
    let mut columns = Vec::with_capacity(fields.len());
    let mut values = Vec::with_capacity(fields.len());
    let mut seen = HashSet::new();
    for field in fields {
        let index = table.column(field.column)?;
        let column = &table.columns[index];
        if !column.writable() || !seen.insert(index) || update && table.key.contains(&index) {
            return Err(Error::new(Kind::Invalid));
        }
        *bytes += field.value.as_ref().map_or(0, String::len);
        if *bytes > DRAFT_BYTES {
            return Err(Error::new(Kind::Limit));
        }
        let value = super::value::input(column, field.value.as_deref())?;
        values.push(statement.typed(column, &value, false)?);
        columns.push(quote(&column.name));
    }
    Ok((columns, values))
}
