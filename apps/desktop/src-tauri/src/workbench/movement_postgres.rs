mod blobs;
#[cfg(all(test, feature = "fixtures"))]
mod tests;

use super::{EditorSource, State, Workbench};
use crate::data_movement::recovery::{Counts, Evidence, authority_digest};
use crate::{
    data_movement::adapter::{
        BatchWrite, Column, Commit, DataType, ForeignKey, Index, KeyedWrite, PAGE_BYTES, PAGE_ROWS,
        ReadError, ReadLimit, Relational, RowDisposition, Schema, Table, UpdateReference,
    },
    workspaces::Workspace,
};
use datastratum_core::{
    DiagramObjectRef, DiagramReferentialAction, MovementEndpoint, MovementObjects, MovementRow,
    MovementSpool, MovementStep, MovementWriteMode, OperationState, Row, Value,
};
use datastratum_postgres::{
    EditorParameter, Error, Event, PageLimits, Session, ToSql, TransactionStatus,
    table::{Table as NativeTable, quote},
};
use std::{future::ready, sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, mpsc};

const STALE: &str = "The PostgreSQL movement endpoint changed or closed.";
const CHANGED: &str = "The PostgreSQL relation changed after review.";
const INSERT_BLOCKER: &str =
    "A required PostgreSQL column does not support exact insert and readback.";
const PAGE_OBJECTS: usize = 128;

struct PostgresMovement {
    workspace: Arc<Workspace>,
    endpoint: MovementEndpoint,
    source: EditorSource,
}

struct Connection {
    session: Session,
    _slot: OwnedSemaphorePermit,
}

impl Workbench {
    pub(crate) async fn movement_postgres(
        &self,
        workspace: Arc<Workspace>,
        endpoint: MovementEndpoint,
    ) -> Result<Arc<dyn Relational>, String> {
        let source = {
            let state = self.state.lock().await;
            match &*state {
                State::Connected(connected)
                    if connected.target.session_id == endpoint.id.session_id
                        && connected.target.database == endpoint.database =>
                {
                    connected.editors.source.clone()
                }
                _ => return Err(STALE.into()),
            }
        };
        let adapter = PostgresMovement {
            workspace,
            endpoint,
            source,
        };
        adapter.check_current().await?;
        Ok(Arc::new(adapter))
    }
}

impl PostgresMovement {
    async fn fresh(&self) -> Result<Connection, String> {
        self.check_current().await?;
        let slot = self
            .workspace
            .workbench
            .editor_slots
            .clone()
            .try_acquire_owned()
            .map_err(
                |_| "Close a PostgreSQL editor or finish another job to free a native session.",
            )?;
        let database = self.source.open().await?;
        self.check_current().await?;
        Ok(Connection {
            session: database.session,
            _slot: slot,
        })
    }

    async fn admitted(
        &self,
        session: &mut Session,
        expected: &Table,
        read_only: bool,
    ) -> Result<NativeTable, String> {
        self.admitted_in_mode(session, expected, read_only, MovementWriteMode::Append)
            .await
    }

    async fn admitted_in_mode(
        &self,
        session: &mut Session,
        expected: &Table,
        read_only: bool,
        mode: MovementWriteMode,
    ) -> Result<NativeTable, String> {
        let table = NativeTable::describe(session, &expected.object.schema, &expected.object.name)
            .await
            .map_err(|error| error.to_string())?;
        begin(session, read_only).await?;
        let live = describe(session, &table).await?;
        if live != *expected
            || table.database_name() != self.endpoint.database
            || !read_only
                && self
                    .keyed_write_blocker(&live, &live.primary_key, mode)
                    .is_some()
        {
            return Err(CHANGED.into());
        }
        Ok(table)
    }
}

fn data_type(column: &datastratum_postgres::table::TableColumn) -> DataType {
    use DataType::*;
    let length = column
        .type_modifier()
        .checked_sub(4)
        .and_then(|length| u32::try_from(length).ok());
    let fraction = u8::try_from(column.type_modifier())
        .ok()
        .filter(|n| *n <= 6)
        .unwrap_or(6);
    match column.type_oid {
        16 => Boolean,
        17 => Bytes { limit: None },
        20 => Integer {
            bits: 64,
            signed: true,
        },
        21 => Integer {
            bits: 16,
            signed: true,
        },
        23 => Integer {
            bits: 32,
            signed: true,
        },
        25 => Text { limit: None },
        114 => Json,
        700 => Float { bits: 32 },
        701 => Float { bits: 64 },
        1043 => Text { limit: length },
        1082 => Date,
        1083 => Time {
            fraction,
            zoned: false,
        },
        1114 | 1184 => Timestamp {
            fraction,
            zoned: column.type_oid == 1184,
        },
        1700 => match length {
            Some(modifier) => Decimal {
                precision: Some((modifier >> 16) as u16),
                scale: Some((((modifier & 0x7ff) as i16) ^ 0x400) - 0x400),
            },
            None => Decimal {
                precision: None,
                scale: None,
            },
        },
        2950 => Uuid,
        _ => Unsupported,
    }
}

async fn describe(session: &mut Session, table: &NativeTable) -> Result<Table, String> {
    let identity = table.movement_identity(session).await.map_err(|error| {
        row_security_refusal(table, error.sqlstate()).unwrap_or_else(|| error.to_string())
    })?;
    let columns: Vec<_> = table
        .visible_columns()
        .map(|column| {
            let data_type = data_type(column);
            Column {
                name: column.name.clone(),
                native_type: column.native_type.clone(),
                nullable: column.nullable,
                writable: column.insertable
                    && !column.generated
                    && !column.identity_always
                    && data_type != DataType::Unsupported,
                updatable: column.updatable
                    && !column.generated
                    && data_type != DataType::Unsupported,
                defaulted: column.has_default || column.identity || column.generated,
                changes_itself: column.generated,
                data_type,
            }
        })
        .collect();
    let primary_key = table
        .key
        .iter()
        .filter(|key| key.primary)
        .flat_map(|key| &key.columns)
        .filter_map(|attnum| table.column(*attnum))
        .map(|column| column.name.clone())
        .collect();
    let unavailable = table.columns.iter().any(|column| {
        !column.nullable
            && !column.generated
            && !column.identity
            && !column.has_default
            && (!column.selectable
                || !column.insertable
                || data_type(column) == DataType::Unsupported)
    });
    Ok(Table {
        object: DiagramObjectRef::new(&table.schema, &table.name),
        physical_identity: identity.physical,
        revision: identity.revision,
        setup_revision: Some(identity.setup_revision),
        columns,
        primary_key,
        unique_keys: Vec::new(),
        write_blocker: identity
            .write_blocker
            .map(str::to_owned)
            .or_else(|| unavailable.then(|| INSERT_BLOCKER.into())),
        update_references: identity
            .update_references
            .into_iter()
            .map(|reference| UpdateReference {
                through: format!(
                    "foreign key {:?} on {}.{} (ON UPDATE {})",
                    reference.constraint, reference.schema, reference.table, reference.action
                ),
                columns: reference.columns,
            })
            .collect(),
        // Reads run with row_security off, so a filtering policy fails loudly.
        source_notice: None,
    })
}

async fn command(
    session: &mut Session,
    sql: &str,
) -> Result<datastratum_postgres::Completion, Error> {
    session
        .operation()?
        .run_with_deadline(
            sql,
            &[],
            PageLimits::default(),
            Duration::from_secs(15),
            |_| ready(Ok(())),
        )
        .await
}

async fn begin(session: &mut Session, read_only: bool) -> Result<(), String> {
    let statement = if read_only {
        "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"
    } else {
        "BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE"
    };
    command(session, statement)
        .await
        .map_err(|error| error.to_string())?;
    command(session, "SET LOCAL lock_timeout TO '3s'")
        .await
        .map_err(|error| error.to_string())?;
    command(session, "SET LOCAL statement_timeout TO '15s'")
        .await
        .map_err(|error| error.to_string())?;
    if read_only {
        // A policy must never hide rows from a copy or its readback. With
        // row_security off, PostgreSQL raises an error instead of filtering.
        command(session, "SET LOCAL row_security TO off")
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Explain a read that row-level security refused under `row_security = off`.
fn row_security_refusal(table: &NativeTable, sqlstate: Option<&str>) -> Option<String> {
    (sqlstate == Some("42501") && table.has_row_security()).then(|| {
        format!(
            "Row-level security on {}.{} would hide rows from this PostgreSQL role, so a transfer cannot read all of the table. Connect with a role that its policies do not apply to, such as the table owner or a role with BYPASSRLS.",
            table.schema, table.name
        )
    })
}

fn read_error(table: &NativeTable, error: Error) -> String {
    let sqlstate = match &error {
        Error::Database { sqlstate, .. } => Some(sqlstate.as_str()),
        _ => None,
    };
    row_security_refusal(table, sqlstate).unwrap_or_else(|| error.to_string())
}

async fn query(
    session: &mut Session,
    sql: &str,
    bindings: &[&(dyn ToSql + Sync)],
    limit: usize,
) -> Result<Vec<Row>, String> {
    query_bounded(session, sql, bindings, limit, 4 * PAGE_BYTES).await
}

async fn query_bounded(
    session: &mut Session,
    sql: &str,
    bindings: &[&(dyn ToSql + Sync)],
    limit: usize,
    byte_limit: usize,
) -> Result<Vec<Row>, String> {
    let mut rows = Vec::new();
    let mut bytes = 0;
    session
        .operation()
        .map_err(|error| error.to_string())?
        .run_with_deadline(
            sql,
            bindings,
            PageLimits::default(),
            Duration::from_secs(15),
            |event| {
                if let Event::Page(page) = event {
                    bytes += page.encoded_bytes;
                    if rows.len() + page.rows.len() > limit || bytes > byte_limit {
                        return ready(Err(Error::RowTooLarge));
                    }
                    rows.extend(page.rows);
                }
                ready(Ok(()))
            },
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok(rows)
}

fn placeholders(count: usize) -> String {
    (1..=count)
        .map(|index| format!("${index}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn selected_columns(table: &Table, columns: &[String]) -> Result<Vec<String>, String> {
    if columns.is_empty()
        || columns.iter().any(|name| {
            !table
                .columns
                .iter()
                .any(|column| &column.name == name && column.writable)
        })
    {
        return Err("A reviewed PostgreSQL column is unavailable for exact insertion.".into());
    }
    Ok(columns.iter().map(|name| quote(name)).collect())
}

fn input(value: &Value) -> Result<Option<String>, String> {
    let text = match value {
        Value::Null => return Ok(None),
        Value::Bool(value) => value.to_string(),
        Value::Int64(text)
        | Value::Decimal(text)
        | Value::Float(text)
        | Value::Temporal(text)
        | Value::Text(text)
        | Value::Uuid(text)
        | Value::Json(text) => text.clone(),
        Value::Bytes(bytes) => {
            let mut text = String::from("\\x");
            const HEX: &[u8] = b"0123456789abcdef";
            for &byte in bytes {
                text.push(HEX[(byte >> 4) as usize] as char);
                text.push(HEX[(byte & 15) as usize] as char);
            }
            text
        }
        _ => return Err("A value has no verified PostgreSQL input representation.".into()),
    };
    Ok(Some(text))
}

async fn bound_query(
    session: &mut Session,
    sql: &str,
    values: &[Value],
    limit: usize,
) -> Result<Vec<Row>, String> {
    let text: Vec<_> = values.iter().map(input).collect::<Result<_, _>>()?;
    let params: Vec<_> = text
        .iter()
        .map(|value| EditorParameter::new(value.as_deref()))
        .collect();
    let params: Vec<&(dyn ToSql + Sync)> = params.iter().map(|arg| arg as _).collect();
    query(session, sql, &params, limit).await
}

fn canonical_fraction(text: &str) -> &str {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        text
    }
}

pub(super) fn transferred_values_equal(actual: &Value, expected: &Value) -> bool {
    fn temporal(value: &str) -> String {
        let unzoned = value
            .strip_suffix('Z')
            .or_else(|| value.strip_suffix("+00:00"));
        let suffix = if unzoned.is_some() { "Z" } else { "" };
        let text = canonical_fraction(unzoned.unwrap_or(value));
        format!("{}{suffix}", text.replace(' ', "T"))
    }
    match (actual, expected) {
        (Value::Decimal(a), Value::Decimal(b)) => canonical_fraction(a) == canonical_fraction(b),
        (Value::Temporal(a), Value::Temporal(b)) => temporal(a) == temporal(b),
        _ => actual == expected,
    }
}

fn observed(row: &[Value], expected: &[Value], xid: &str) -> bool {
    row.split_last().is_some_and(|(id, values)| {
        id == &Value::Text(xid.into())
            && values.len() == expected.len()
            && values
                .iter()
                .zip(expected)
                .all(|(actual, expected)| transferred_values_equal(actual, expected))
    })
}

async fn commit(session: &mut Session, proof: Option<serde_json::Value>) -> BatchWrite {
    let (outcome, message) = match command(session, "COMMIT").await {
        Ok(result)
            if result.transaction == TransactionStatus::Idle
                && result.command_tag.as_deref() == Some("COMMIT") =>
        {
            (
                Commit::Committed,
                "PostgreSQL acknowledged the commit.".into(),
            )
        }
        Ok(_) => (
            Commit::Unknown,
            "PostgreSQL returned an unexpected commit status.".into(),
        ),
        Err(error) if error.operation_state() == OperationState::OutcomeUnknown => {
            (Commit::Unknown, error.to_string())
        }
        Err(error) => (Commit::Rejected, error.to_string()),
    };
    BatchWrite {
        outcome,
        message,
        proof,
    }
}

async fn reject_batch(session: &mut Session, reason: String) -> Result<BatchWrite, String> {
    match command(session, "ROLLBACK").await {
        Ok(_) => Err(reason),
        Err(_) => Ok(BatchWrite {
            outcome: Commit::Unknown,
            message: reason,
            proof: None,
        }),
    }
}

#[async_trait::async_trait]
impl Relational for PostgresMovement {
    fn endpoint(&self) -> &MovementEndpoint {
        &self.endpoint
    }

    async fn check_current(&self) -> Result<(), String> {
        if self.workspace.is_closing() {
            return Err(STALE.into());
        }
        if let Some(guard) = self.source.revision_guard() {
            guard().await?;
        }
        let state = self.workspace.workbench.state.lock().await;
        if !self.workspace.is_closing()
            && matches!(&*state, State::Connected(c) if c.target.session_id == self.endpoint.id.session_id && c.target.database == self.endpoint.database)
        {
            Ok(())
        } else {
            Err(STALE.into())
        }
    }

    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        let mut connection = self.fresh().await?;
        let schema = after.as_ref().map(|name| name.schema.as_str());
        let name = after.as_ref().map(|name| name.name.as_str());
        let sql = r#"SELECT n.nspname::text, c.relname::text FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
            WHERE c.relkind='r' AND n.nspname NOT IN ('pg_catalog','information_schema')
              AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp_%'
              AND pg_catalog.has_schema_privilege(n.oid,'USAGE') AND pg_catalog.has_any_column_privilege(c.oid,'SELECT')
              AND ($1::text IS NULL OR (n.nspname::text COLLATE pg_catalog."C", c.relname::text COLLATE pg_catalog."C") > ($1, $2::text))
            ORDER BY n.nspname::text COLLATE pg_catalog."C", c.relname::text COLLATE pg_catalog."C" LIMIT 129"#;
        let mut objects = query(
            &mut connection.session,
            sql,
            &[&schema, &name],
            PAGE_OBJECTS + 1,
        )
        .await?
        .into_iter()
        .map(|row| match row.as_slice() {
            [Value::Text(schema), Value::Text(name)] => Ok(DiagramObjectRef::new(schema, name)),
            _ => Err(CHANGED.to_owned()),
        })
        .collect::<Result<Vec<_>, _>>()?;
        let has_more = objects.len() > PAGE_OBJECTS;
        objects.truncate(PAGE_OBJECTS);
        let next_after = has_more.then(|| objects.last().cloned()).flatten();
        self.check_current().await?;
        Ok(MovementObjects {
            objects,
            next_after,
        })
    }

    async fn inspect(&self, object: &DiagramObjectRef) -> Result<Option<Table>, String> {
        let mut connection = self.fresh().await?;
        let lookup = "SELECT c.relkind::text FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace \
            WHERE n.nspname::text COLLATE pg_catalog.\"C\"=$1 AND c.relname::text COLLATE pg_catalog.\"C\"=$2";
        let rows = query(
            &mut connection.session,
            lookup,
            &[&object.schema, &object.name],
            1,
        )
        .await?;
        let table =
            match rows.first().map(Vec::as_slice) {
                None => return Ok(None),
                Some([Value::Text(kind)]) if kind == "r" => {
                    NativeTable::describe(&mut connection.session, &object.schema, &object.name)
                        .await
                        .map_err(|error| error.to_string())?
                }
                _ => return Err(
                    "This name is occupied by an object other than an ordinary PostgreSQL table."
                        .into(),
                ),
            };
        begin(&mut connection.session, true).await?;
        let descriptor = describe(&mut connection.session, &table).await?;
        self.check_current().await?;
        Ok(Some(descriptor))
    }

    async fn stream(&self, table: &Table, output: mpsc::Sender<Vec<Row>>) -> Result<(), ReadError> {
        let mut connection = self.fresh().await?;
        let admitted = self.admitted(&mut connection.session, table, true).await?;
        let names = table
            .columns
            .iter()
            .map(|column| quote(&column.name))
            .collect::<Vec<_>>()
            .join(", ");
        let mut sql = format!(
            "DECLARE ds_movement_rows NO SCROLL CURSOR FOR SELECT {names} FROM ONLY {}",
            admitted.qualified_name()
        );
        if !table.primary_key.is_empty() {
            let order = table
                .primary_key
                .iter()
                .map(|name| quote(name))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(" ORDER BY ");
            sql.push_str(&order);
        }
        command(&mut connection.session, &sql)
            .await
            .map_err(|error| read_error(&admitted, error))?;
        // Each bounded FETCH runs under its own statement timeout, so a table
        // that takes longer than the timeout to write is still read completely.
        let fetch = format!("FETCH FORWARD {PAGE_ROWS} FROM ds_movement_rows");
        loop {
            let mut fetched = 0;
            connection
                .session
                .operation()
                .map_err(|error| error.to_string())?
                .run(
                    &fetch,
                    &[],
                    PageLimits::new(PAGE_ROWS, PAGE_BYTES).map_err(|error| error.to_string())?,
                    |event| {
                        let output = &output;
                        if let Event::Page(page) = &event {
                            fetched += page.rows.len();
                        }
                        async move {
                            if let Event::Page(page) = event {
                                output
                                    .send(page.rows)
                                    .await
                                    .map_err(|_| Error::ConsumerClosed)?;
                            }
                            Ok(())
                        }
                    },
                )
                .await
                .map_err(|error| match error {
                    Error::RowTooLarge => ReadError::Limit(ReadLimit::RowBytes(PAGE_BYTES)),
                    Error::FrameTooLarge => ReadError::Limit(ReadLimit::FrameBytes(
                        datastratum_postgres::MAX_FRAME_BYTES,
                    )),
                    other => read_error(&admitted, other).into(),
                })?;
            if fetched < PAGE_ROWS {
                break;
            }
            self.check_current().await?;
        }
        Ok(self.check_current().await?)
    }

    async fn stream_rows(
        &self,
        table: &Table,
        spool: &MovementSpool,
        output: mpsc::Sender<Vec<MovementRow>>,
    ) -> Result<(), ReadError> {
        self.stream_blobs(table, spool, output).await
    }

    async fn append_rows(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[MovementRow],
        spool: &MovementSpool,
    ) -> Result<BatchWrite, String> {
        if rows.iter().all(|row| row.blobs.is_empty()) {
            return self
                .append(
                    table,
                    columns,
                    &rows
                        .iter()
                        .map(|row| row.values.clone())
                        .collect::<Vec<_>>(),
                )
                .await;
        }
        self.write_blob(
            table,
            &table.primary_key,
            columns,
            rows,
            MovementWriteMode::Append,
            spool,
        )
        .await
        .map(|result| result.write)
    }

    async fn write_keyed_rows(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        mode: MovementWriteMode,
        spool: &MovementSpool,
    ) -> Result<KeyedWrite, String> {
        if rows.iter().all(|row| row.blobs.is_empty()) {
            return self
                .write_keyed(
                    table,
                    match_columns,
                    columns,
                    &rows
                        .iter()
                        .map(|row| row.values.clone())
                        .collect::<Vec<_>>(),
                    mode,
                )
                .await;
        }
        self.write_blob(table, match_columns, columns, rows, mode, spool)
            .await
    }

    async fn verify_rows(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        proof: &serde_json::Value,
        _equivalent_keys: bool,
        spool: &MovementSpool,
    ) -> Result<u64, String> {
        if match_columns != table.primary_key {
            return Err(CHANGED.into());
        }
        if rows.iter().all(|row| row.blobs.is_empty()) {
            return self
                .verify(
                    table,
                    columns,
                    &rows
                        .iter()
                        .map(|row| row.values.clone())
                        .collect::<Vec<_>>(),
                    proof,
                )
                .await;
        }
        self.verify_blob(table, columns, rows, proof, spool).await
    }

    async fn append(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
    ) -> Result<BatchWrite, String> {
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        let native = self.admitted(session, table, false).await?;
        let names = selected_columns(table, columns)?.join(", ");
        let xid_capture = query(
            session,
            "SELECT pg_catalog.pg_current_xact_id()::text",
            &[],
            1,
        )
        .await?;
        let xid = match xid_capture.first().map(Vec::as_slice) {
            Some([Value::Text(text)]) => text.parse::<u64>().map_err(|_| CHANGED)? as u32,
            _ => return Err(CHANGED.into()),
        }
        .to_string();
        let sql = format!(
            "INSERT INTO {} ({names}) VALUES ({}) RETURNING {names}, xmin::text",
            native.qualified_name(),
            placeholders(columns.len())
        );
        for row in rows {
            if row.len() != columns.len() {
                return Err(CHANGED.into());
            }
            self.check_current().await?;
            let inserts = bound_query(session, &sql, row, 1).await;
            if !matches!(&inserts, Ok(image) if image.len() == 1 && observed(&image[0], row, &xid))
            {
                let reason = inserts.err().unwrap_or_else(|| {
                    "PostgreSQL changed a reviewed value or did not insert precisely one row."
                        .into()
                });
                return reject_batch(session, reason).await;
            }
        }
        match describe(session, &native).await {
            Ok(current) if current == *table => (),
            Ok(_) => return reject_batch(session, CHANGED.into()).await,
            Err(reason) => return reject_batch(session, reason).await,
        }
        self.check_current().await?;
        Ok(commit(session, Some(serde_json::Value::String(xid))).await)
    }

    fn keyed_write_blocker(
        &self,
        table: &Table,
        match_columns: &[String],
        mode: MovementWriteMode,
    ) -> Option<String> {
        if match_columns != table.primary_key {
            return Some(
                "This destination requires its native primary key for the selected write mode."
                    .into(),
            );
        }
        table
            .write_blocker
            .clone()
            .filter(|reason| mode != MovementWriteMode::UpdateOnly || reason != INSERT_BLOCKER)
    }

    async fn write_keyed(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Result<KeyedWrite, String> {
        if match_columns != table.primary_key {
            return Err(
                "The selected match columns differ from this destination's native primary key."
                    .into(),
            );
        }
        use MovementWriteMode::{Append, InsertMissing, UpdateOnly, Upsert};
        use RowDisposition::{Inserted, Skipped, Updated};
        if mode == Append {
            return self
                .append(table, columns, rows)
                .await
                .map(|write| KeyedWrite {
                    write,
                    dispositions: vec![Inserted; rows.len()],
                });
        }
        if columns.is_empty()
            || !(1..=PAGE_ROWS).contains(&rows.len())
            || rows.iter().any(|row| row.len() != columns.len())
        {
            return Err(CHANGED.into());
        }
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        let native = self.admitted_in_mode(session, table, false, mode).await?;
        let result = async {
            let mut names = Vec::with_capacity(columns.len());
            let mut assignments = Vec::new();
            for (i, name) in columns.iter().enumerate() {
                if columns[..i].contains(name) {
                    return Err(CHANGED.into());
                }
                let column = table.columns.iter().find(|column| &column.name == name).ok_or(CHANGED)?;
                let key = table.primary_key.contains(name);
                if mode != UpdateOnly && !column.writable
                    || matches!(mode, UpdateOnly | Upsert) && !key && !column.updatable
                {
                    return Err(CHANGED.into());
                }
                let name = quote(name);
                if !key {
                    assignments.push(format!("{name} = ${}", i + 1));
                }
                names.push(name);
            }
            let keys = table.primary_key.iter().map(|key| {
                columns.iter().position(|column| column == key).ok_or(CHANGED)
            }).collect::<Result<Vec<_>, _>>()?;
            if keys.is_empty() {
                return Err(CHANGED.into());
            }
            let key = native.key.as_ref().filter(|key| key.primary).ok_or(CHANGED)?;
            let constraint = query(
                session,
                "SELECT conname::pg_catalog.text FROM pg_catalog.pg_constraint WHERE conrelid=$1 AND conindid=$2 AND contype='p' AND convalidated AND NOT condeferrable",
                &[&native.oid, &key.index_oid],
                1,
            ).await?;
            let conflict = match constraint.as_slice() {
                [row] => match row.as_slice() {
                    [Value::Text(name)] => quote(name),
                    _ => return Err(CHANGED.into()),
                },
                _ => return Err(CHANGED.into()),
            };
            let key_predicate = keys.iter().enumerate().map(|(i, &key)| {
                format!("{} OPERATOR(pg_catalog.=) ${}", names[key], i + 1)
            }).collect::<Vec<_>>().join(" AND ");
            let update_predicate = keys.iter().map(|&key| {
                format!("{} OPERATOR(pg_catalog.=) ${}", names[key], key + 1)
            }).collect::<Vec<_>>().join(" AND ");
            let path = native.qualified_name();
            let names = names.join(", ");
            let lookup = format!("SELECT 1 FROM ONLY {path} WHERE {key_predicate} LIMIT 1");
            let insert = format!(
                "INSERT INTO {path} ({names}) VALUES ({}) ON CONFLICT ON CONSTRAINT {conflict} DO NOTHING RETURNING {names}, xmin::text",
                placeholders(columns.len())
            );
            let update = format!(
                "UPDATE ONLY {path} SET {} WHERE {update_predicate} RETURNING {names}, xmin::text",
                assignments.join(", ")
            );
            let xid_capture = query(session, "SELECT pg_catalog.pg_current_xact_id()::text", &[], 1).await?;
            let xid = match xid_capture.first().map(Vec::as_slice) {
                Some([Value::Text(text)]) => text.parse::<u64>().map_err(|_| CHANGED)? as u32,
                _ => return Err(CHANGED.into()),
            }.to_string();
            let mut dispositions = Vec::with_capacity(rows.len());
            for row in rows {
                self.check_current().await?;
                let key_values = keys.iter().map(|&i| row[i].clone()).collect::<Row>();
                if key_values.contains(&Value::Null) {
                    return Err(CHANGED.into());
                }
                let mut disposition = Skipped;
                // Probe insert-missing first so an existing reviewed key bypasses
                // insert-only constraints. The conflict target handles concurrent inserts.
                if mode == InsertMissing && !bound_query(session, &lookup, &key_values, 1).await?.is_empty() {
                    dispositions.push(Skipped);
                    continue;
                }
                if matches!(mode, UpdateOnly | Upsert) && !assignments.is_empty() {
                    let image = bound_query(session, &update, row, 1).await?;
                    if let Some(values) = image.first() {
                        if !observed(values, row, &xid) { return Err(CHANGED.into()); }
                        disposition = Updated;
                    }
                }
                if mode != UpdateOnly && disposition == Skipped {
                    let image = bound_query(session, &insert, row, 1).await?;
                    if let Some(values) = image.first() {
                        if !observed(values, row, &xid) { return Err(CHANGED.into()); }
                        disposition = Inserted;
                    } else if mode == Upsert && !assignments.is_empty() {
                        // A writer inserted the key after our first UPDATE.
                        let image = bound_query(session, &update, row, 1).await?;
                        if !matches!(image.as_slice(), [values] if observed(values, row, &xid)) {
                            return Err(CHANGED.into());
                        }
                        disposition = Updated;
                    }
                }
                dispositions.push(disposition);
            }
            if describe(session, &native).await? != *table {
                return Err(CHANGED.into());
            }
            self.check_current().await?;
            Ok::<_, String>((xid, dispositions))
        }.await;
        match result {
            Ok((xid, dispositions)) => Ok(KeyedWrite {
                write: commit(session, Some(serde_json::Value::String(xid))).await,
                dispositions,
            }),
            Err(reason) => reject_batch(session, reason).await.map(|write| KeyedWrite {
                write,
                dispositions: Vec::new(),
            }),
        }
    }

    async fn verify(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
        proof: &serde_json::Value,
    ) -> Result<u64, String> {
        let xid = proof
            .as_str()
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or(CHANGED)?
            .to_string();
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        let native = self.admitted(session, table, true).await?;
        if columns.is_empty()
            || columns
                .iter()
                .any(|name| !table.columns.iter().any(|column| &column.name == name))
        {
            return Err(CHANGED.into());
        }
        let names = columns
            .iter()
            .map(|name| quote(name))
            .collect::<Vec<_>>()
            .join(", ");
        let key_positions: Vec<_> = table
            .primary_key
            .iter()
            .map(|key| columns.iter().position(|name| name == key).ok_or(CHANGED))
            .collect::<Result<_, _>>()?;
        if key_positions.is_empty() {
            return Err(CHANGED.into());
        }
        let predicate = table
            .primary_key
            .iter()
            .enumerate()
            .map(|(index, name)| format!("{} OPERATOR(pg_catalog.=) ${}", quote(name), index + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!(
            "SELECT {names}, xmin::text FROM ONLY {} WHERE {predicate} LIMIT 2",
            native.qualified_name()
        );
        let mut matched = 0;
        for row in rows {
            let keys: Vec<_> = key_positions
                .iter()
                .map(|&position| row[position].clone())
                .collect();
            let result = bound_query(session, &sql, &keys, 2).await?;
            if result.len() == 1 && observed(&result[0], row, &xid) {
                matched += 1;
            }
        }
        self.check_current().await?;
        Ok(matched)
    }

    fn can_observe_destination(&self) -> bool {
        true
    }

    fn verification_authority(&self) -> Option<String> {
        match &self.source {
            EditorSource::Saved(_, owner, _) => Some(authority_digest(owner)),
            EditorSource::Launcher(_) => None,
        }
    }

    async fn observe_destination(
        &self,
        table: &Table,
        evidence: &Evidence,
    ) -> Result<Counts, String> {
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        let native = self.admitted(session, table, true).await?;
        if evidence.match_columns != table.primary_key
            || evidence.columns.is_empty()
            || evidence
                .columns
                .iter()
                .any(|name| !table.columns.iter().any(|column| &column.name == name))
        {
            return Err(CHANGED.into());
        }
        if evidence.has_blobs() {
            return self
                .observe_blob_rows(session, table, &native, evidence)
                .await;
        }
        let names = evidence
            .columns
            .iter()
            .map(|name| quote(name))
            .collect::<Vec<_>>()
            .join(", ");
        let predicate = table
            .primary_key
            .iter()
            .enumerate()
            .map(|(index, name)| format!("{} = ${}", quote(name), index + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!(
            "SELECT {names} FROM ONLY {} WHERE {predicate} LIMIT 2",
            native.qualified_name()
        );
        let mut counts = Counts::default();
        for key in &evidence.keys {
            let mut rows = bound_query(session, &sql, key, 2).await?;
            if rows.len() > 1 {
                return Err(CHANGED.into());
            }
            evidence.observe(&mut counts, rows.pop());
        }
        Ok(counts)
    }

    async fn verify_skipped(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Result<u64, String> {
        if match_columns != table.primary_key {
            return Err(
                "The selected match columns differ from this destination's native primary key."
                    .into(),
            );
        }
        let exists = match mode {
            MovementWriteMode::InsertMissing | MovementWriteMode::Upsert => true,
            MovementWriteMode::UpdateOnly => false,
            MovementWriteMode::Append => return Err("Append has no skipped rows.".into()),
        };
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        let native = self.admitted(session, table, true).await?;
        let keys = table
            .primary_key
            .iter()
            .map(|key| {
                columns
                    .iter()
                    .position(|column| column == key)
                    .ok_or(CHANGED)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if keys.is_empty() || rows.iter().any(|row| row.len() != columns.len()) {
            return Err(CHANGED.into());
        }
        let predicate = table
            .primary_key
            .iter()
            .enumerate()
            .map(|(i, key)| format!("{} OPERATOR(pg_catalog.=) ${}", quote(key), i + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!(
            "SELECT 1 FROM ONLY {} WHERE {predicate} LIMIT 1",
            native.qualified_name()
        );
        let mut verified = 0;
        for row in rows {
            let keys = keys.iter().map(|&i| row[i].clone()).collect::<Row>();
            if keys.contains(&Value::Null) {
                return Err(CHANGED.into());
            }
            let found = !bound_query(session, &sql, &keys, 1).await?.is_empty();
            verified += u64::from(found == exists);
        }
        self.check_current().await?;
        Ok(verified)
    }

    async fn schema(&self, table: &Table) -> Result<Schema, String> {
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        let native = self.admitted(session, table, true).await?;
        capture_schema(session, table, &native).await
    }

    async fn apply_schema(&self, steps: &[MovementStep]) -> Result<BatchWrite, String> {
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        begin(session, false).await?;
        for step in steps {
            self.check_current().await?;
            let statement = step
                .statement
                .as_deref()
                .ok_or("The reviewed PostgreSQL schema step is missing.")?;
            if let Err(error) = command(session, statement).await {
                let rollback = command(session, "ROLLBACK").await;
                return Ok(BatchWrite {
                    outcome: if rollback.is_ok() {
                        Commit::Rejected
                    } else {
                        Commit::Unknown
                    },
                    message: error.to_string(),
                    proof: None,
                });
            }
        }
        self.check_current().await?;
        Ok(commit(session, None).await)
    }

    fn can_apply_schema(&self) -> bool {
        true
    }
}

async fn capture_schema(
    session: &mut Session,
    table: &Table,
    native: &NativeTable,
) -> Result<Schema, String> {
    let mut schema = Schema {
        table: table.clone(),
        defaults: vec![],
        indexes: vec![],
        foreign_keys: vec![],
        issues: vec![],
    };
    if native.columns.len() != table.columns.len() {
        schema
            .issues
            .push("The PostgreSQL role cannot see every table column.".into());
    }
    for column in &native.columns {
        if column.identity || column.generated {
            schema.issues.push(format!(
                "PostgreSQL column {} has a generated or identity definition without an exact portable representation.",
                column.name
            ));
        }
    }
    let blockers = query(session, r#"SELECT
        EXISTS(SELECT FROM pg_catalog.pg_class WHERE oid=$1 AND (relispartition OR relrowsecurity OR relhasrules OR relpersistence<>'p' OR reloptions IS NOT NULL)),
        EXISTS(SELECT FROM pg_catalog.pg_inherits WHERE inhrelid=$1 OR inhparent=$1),
        EXISTS(SELECT FROM pg_catalog.pg_trigger WHERE tgrelid=$1 AND NOT tgisinternal),
        EXISTS(SELECT FROM pg_catalog.pg_constraint WHERE conrelid=$1 AND (contype NOT IN ('p','u','f','n') OR NOT convalidated OR contype IN ('p','u') AND condeferrable)),
        EXISTS(SELECT FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_type t ON t.oid=a.atttypid WHERE a.attrelid=$1 AND a.attnum>0 AND NOT a.attisdropped AND a.attcollation <> t.typcollation)"#,
        &[&native.oid], 1).await?;
    let Some(
        [
            Value::Bool(relation),
            Value::Bool(inheritance),
            Value::Bool(triggers),
            Value::Bool(constraints),
            Value::Bool(collation),
        ],
    ) = blockers.first().map(Vec::as_slice)
    else {
        return Err(CHANGED.into());
    };
    for (blocked, reason) in [
        (
            *relation || *inheritance,
            "The PostgreSQL table uses nonportable table options, partitions, inheritance, rules or row policies.",
        ),
        (
            *triggers,
            "The PostgreSQL table has triggers that cannot be migrated exactly.",
        ),
        (
            *constraints,
            "The PostgreSQL table has check, exclusion, unvalidated or deferrable key constraints without an exact migration.",
        ),
        (
            *collation,
            "The PostgreSQL table has a nondefault column collation.",
        ),
    ] {
        if blocked {
            schema.issues.push(reason.into());
        }
    }
    let defaults = query(session, "SELECT a.attname::text, pg_catalog.pg_get_expr(d.adbin,d.adrelid) FROM pg_catalog.pg_attrdef d \
        JOIN pg_catalog.pg_attribute a ON a.attrelid=d.adrelid AND a.attnum=d.adnum WHERE d.adrelid=$1 ORDER BY a.attnum LIMIT 257", &[&native.oid], 256).await?;
    for row in defaults {
        let [Value::Text(name), Value::Text(expression)] = row.as_slice() else {
            return Err(CHANGED.into());
        };
        let column = table
            .columns
            .iter()
            .find(|column| &column.name == name)
            .ok_or(CHANGED)?;
        if let Some(value) = constant_default(&column.data_type, expression) {
            schema.defaults.push((name.clone(), value));
        }
    }
    let indexes = query(session, r#"SELECT idx.relname::text, i.indisunique,
        a.attname::text, (i.indoption[g.pos] & 1) <> 0,
        am.amname='btree' AND i.indisvalid AND i.indisready AND i.indpred IS NULL AND i.indexprs IS NULL
            AND i.indnkeyatts=i.indnatts AND NOT COALESCE((pg_catalog.to_jsonb(i)->>'indnullsnotdistinct')::boolean,false)
            AND op.opcdefault AND op.opcnamespace='pg_catalog'::pg_catalog.regnamespace AND i.indcollation[g.pos]=a.attcollation
            AND ((i.indoption[g.pos] & 1)<>0) = ((i.indoption[g.pos] & 2)<>0)
        FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class idx ON idx.oid=i.indexrelid
        JOIN pg_catalog.pg_am am ON am.oid=idx.relam
        CROSS JOIN LATERAL generate_series(0,i.indnkeyatts-1) AS g(pos)
        LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=i.indkey[g.pos]
        LEFT JOIN pg_catalog.pg_opclass op ON op.oid=i.indclass[g.pos]
        WHERE i.indrelid=$1 AND NOT i.indisprimary ORDER BY idx.oid,g.pos LIMIT 2049"#,
        &[&native.oid], 2048).await?;
    for row in indexes {
        match row.as_slice() {
            [
                Value::Text(name),
                Value::Bool(unique),
                Value::Text(column),
                Value::Bool(descending),
                Value::Bool(true),
            ] => {
                if schema
                    .indexes
                    .last()
                    .is_none_or(|index| &index.name != name)
                {
                    schema.indexes.push(Index {
                        name: name.clone(),
                        columns: vec![],
                        unique: *unique,
                    });
                }
                schema
                    .indexes
                    .last_mut()
                    .expect("index was established")
                    .columns
                    .push((column.clone(), *descending));
            }
            [Value::Text(name), ..] => schema.issues.push(format!(
                "PostgreSQL index {name} has unsupported ordering, expressions or options."
            )),
            _ => return Err(CHANGED.into()),
        }
    }
    let foreign = query(session, r#"SELECT k.conname::text, n.nspname::text, referenced.relname::text,
        src.attname::text, dst.attname::text, k.confupdtype::text, k.confdeltype::text, k.condeferrable,
        k.convalidated AND NOT k.condeferred AND k.confmatchtype='s'
           AND NOT COALESCE((pg_catalog.to_jsonb(k)->>'conperiod')::boolean,false)
           AND COALESCE((pg_catalog.to_jsonb(k)->>'conenforced')::boolean,true)
           AND (pg_catalog.to_jsonb(k)->>'confdelsetcols') IS NULL
        FROM pg_catalog.pg_constraint k JOIN pg_catalog.pg_class referenced ON referenced.oid=k.confrelid
        JOIN pg_catalog.pg_namespace n ON n.oid=referenced.relnamespace
        CROSS JOIN LATERAL generate_subscripts(k.conkey,1) AS g(pos)
        JOIN pg_catalog.pg_attribute src ON src.attrelid=k.conrelid AND src.attnum=k.conkey[g.pos]
        JOIN pg_catalog.pg_attribute dst ON dst.attrelid=k.confrelid AND dst.attnum=k.confkey[g.pos]
        WHERE k.conrelid=$1 AND k.contype='f' ORDER BY k.oid,g.pos LIMIT 2049"#,
        &[&native.oid], 2048).await?;
    for row in foreign {
        match row.as_slice() {
            [Value::Text(name), Value::Text(namespace), Value::Text(target), Value::Text(source_column), Value::Text(target_column), Value::Text(update), Value::Text(delete), Value::Bool(deferrable), Value::Bool(true)] => {
                if schema.foreign_keys.last().is_none_or(|key| &key.name != name) {
                    schema.foreign_keys.push(ForeignKey {
                        name: name.clone(), columns: vec![], target: DiagramObjectRef::new(namespace, target), target_columns: vec![],
                        on_update: referential_action(update)?, on_delete: referential_action(delete)?, deferrable: *deferrable,
                    });
                }
                let key = schema.foreign_keys.last_mut().expect("foreign key was established");
                key.columns.push(source_column.clone());
                key.target_columns.push(target_column.clone());
            }
            [Value::Text(name), ..] => schema.issues.push(format!("PostgreSQL foreign key {name} has migration options without an exact representation.")),
            _ => return Err(CHANGED.into()),
        }
    }
    schema.issues.sort();
    schema.issues.dedup();
    Ok(schema)
}

fn referential_action(action: &str) -> Result<DiagramReferentialAction, String> {
    use DiagramReferentialAction::*;
    Ok(match action {
        "a" => NoAction,
        "r" => Restrict,
        "c" => Cascade,
        "n" => SetNull,
        "d" => SetDefault,
        _ => return Err(CHANGED.into()),
    })
}

fn constant_default(kind: &DataType, expression: &str) -> Option<Value> {
    // pg_get_expr can emit functions, operators and sequence references. Decode
    // only constants and never execute the captured source expression.
    let value = if let Some(text) = expression.strip_prefix('\'') {
        let mut chars = text.char_indices().peekable();
        let mut value = String::new();
        let end = loop {
            let (offset, character) = chars.next()?;
            if character == '\'' {
                if chars.peek().is_some_and(|(_, next)| *next == '\'') {
                    chars.next();
                } else {
                    break offset + 1;
                }
            }
            value.push(character);
        };
        let suffix = &text[end..];
        if !suffix.is_empty()
            && !matches!(
                suffix,
                "::text"
                    | "::character varying"
                    | "::numeric"
                    | "::date"
                    | "::time without time zone"
                    | "::timestamp without time zone"
                    | "::timestamp with time zone"
                    | "::uuid"
                    | "::json"
                    | "::bigint"
                    | "::smallint"
                    | "::integer"
            )
        {
            return None;
        }
        value
    } else {
        expression.to_owned()
    };
    Some(match kind {
        DataType::Boolean
            if value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false") =>
        {
            Value::Bool(value.eq_ignore_ascii_case("true"))
        }
        DataType::Integer { signed: true, .. } => {
            Value::Int64(value.parse::<i64>().ok()?.to_string())
        }
        DataType::Decimal { .. }
            if value
                .strip_prefix('-')
                .unwrap_or(&value)
                .chars()
                .all(|ch| ch.is_ascii_digit() || ch == '.') =>
        {
            Value::Decimal(value)
        }
        DataType::Text { .. } if expression.starts_with('\'') => Value::Text(value),
        DataType::Date | DataType::Time { .. } | DataType::Timestamp { .. }
            if expression.starts_with('\'') =>
        {
            Value::Temporal(value)
        }
        DataType::Uuid if expression.starts_with('\'') => Value::Uuid(value),
        DataType::Json if expression.starts_with('\'') => Value::Json(value),
        _ => return None,
    })
}
