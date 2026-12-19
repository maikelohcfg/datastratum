use super::{Profiles, State, Workbench};
use crate::data_movement::recovery::{Counts, Evidence, authority_digest};
use crate::{
    data_movement::adapter::{
        BatchWrite, Column, Commit, DataType, ForeignKey, Index, KeyedWrite, ReadError, ReadLimit,
        Relational, Schema, Table, UpdateReference, inline_rows,
    },
    workspaces::Workspace,
};
use datastratum_core::{
    DiagramObjectRef, DiagramReferentialAction, MovementEndpoint, MovementEngine, MovementObjects,
    MovementRow, MovementSpool, MovementStep, MovementWriteMode, Row, Value,
};
use datastratum_mysql::{
    Family, INSERT_BLOCKER, MovementColumn, MovementReadLimit, MovementTable, MovementWrite,
    MysqlConnection, TableError, TableFailure,
};
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

const STALE: &str = "The MySQL or MariaDB movement endpoint changed or closed.";
const CHANGED: &str = "The table definition or destination privileges changed after review.";
const PORTABLE_INSERT_BLOCKER: &str =
    "A required MySQL or MariaDB field lacks a portable input and readback type.";

struct MysqlMovement {
    workspace: Arc<Workspace>,
    endpoint: MovementEndpoint,
    profiles: Profiles,
    owner: (Uuid, u32),
    family: Family,
}

impl Workbench {
    pub(crate) async fn movement_mysql(
        &self,
        workspace: Arc<Workspace>,
        endpoint: MovementEndpoint,
    ) -> Result<Arc<dyn Relational>, String> {
        let family = match endpoint.engine {
            MovementEngine::Mysql => Family::Mysql,
            MovementEngine::Mariadb => Family::Mariadb,
            _ => return Err(STALE.into()),
        };
        let (profiles, owner) = {
            let state = self.state.lock().await;
            match &*state {
                State::Mysql(connection)
                    if connection.target.session_id == endpoint.id.session_id
                        && connection.target.database == endpoint.database
                        && connection.client.report().family == Some(family) =>
                {
                    (connection.profiles.clone(), connection.owner)
                }
                _ => return Err(STALE.into()),
            }
        };
        let adapter = MysqlMovement {
            workspace,
            endpoint,
            profiles,
            owner,
            family,
        };
        adapter.check_current().await?;
        Ok(Arc::new(adapter))
    }
}

impl MysqlMovement {
    async fn fresh(&self) -> Result<MysqlConnection, String> {
        self.check_current().await?;
        let database = self.endpoint.database.clone();
        let owner = self.owner;
        let material = self
            .profiles
            .run(move |profiles| profiles.saved_material_for_database(owner, &database))
            .await?;
        let connection = material.connect_mysql_editor().await.map_err(|check| {
            message(&check.message, check.server_code, check.sqlstate.as_deref())
        })?;
        self.check_current().await?;
        if connection.report().family != Some(self.family)
            || connection.report().database.as_ref() != Some(&self.endpoint.database)
        {
            return Err(STALE.into());
        }
        Ok(connection)
    }

    fn scoped(&self, object: &DiagramObjectRef) -> Result<(), String> {
        if object.schema == self.endpoint.database && !object.name.is_empty() {
            Ok(())
        } else {
            Err(STALE.into())
        }
    }

    async fn admitted(
        &self,
        connection: &mut MysqlConnection,
        expected: &Table,
    ) -> Result<MovementTable, String> {
        self.scoped(&expected.object)?;
        let native = connection
            .movement_table(&expected.object.name)
            .await
            .map_err(|error| metadata_error(&expected.object, error))?
            .ok_or(CHANGED)?;
        if describe(expected.object.clone(), &native) == *expected {
            Ok(native)
        } else {
            Err(CHANGED.into())
        }
    }
}

fn message(message: &str, code: Option<impl std::fmt::Display>, state: Option<&str>) -> String {
    match (code, state) {
        (Some(code), Some(state)) => format!("{message} [Error {code}, SQLSTATE {state}]"),
        (Some(code), None) => format!("{message} [Error {code}]"),
        _ => message.into(),
    }
}

fn native_error(error: TableError) -> String {
    message(&error.to_string(), error.code, error.sqlstate.as_deref())
}

fn movement_read_error(error: TableError) -> ReadError {
    match error.movement_read_limit() {
        Some(MovementReadLimit::Cell { column, bytes }) => ReadError::Limit(ReadLimit::Cell {
            column: column.clone(),
            bytes: *bytes,
        }),
        Some(MovementReadLimit::Row { bytes }) => ReadError::Limit(ReadLimit::RowBytes(*bytes)),
        Some(MovementReadLimit::KeylessCell { column }) => {
            ReadError::Limit(ReadLimit::KeylessCell {
                column: column.clone(),
            })
        }
        None => native_error(error).into(),
    }
}

fn metadata_error(object: &DiagramObjectRef, error: TableError) -> String {
    if error.kind == TableFailure::Limit && error.movement_read_limit().is_none() {
        return format!(
            "The native catalog definition of {:?}.{:?} exceeds the transfer metadata limit. Review a table with a simpler schema.",
            object.schema, object.name,
        );
    }
    native_error(error)
}

fn data_type(column: &MovementColumn) -> DataType {
    use DataType::*;
    if !column.supported {
        return Unsupported;
    }
    let kind = column
        .native_type
        .split(['(', ' '])
        .next()
        .unwrap_or_default();
    let args = column
        .native_type
        .split_once('(')
        .and_then(|(_, args)| args.split_once(')'))
        .map(|(args, _)| args);
    let fraction = args
        .and_then(|digits| digits.parse::<u8>().ok())
        .filter(|digits| *digits <= 6)
        .unwrap_or(0);
    let unsigned = column
        .native_type
        .split_ascii_whitespace()
        .any(|word| word == "unsigned");
    let bits = match kind {
        "tinyint" => Some(8),
        "smallint" => Some(16),
        "mediumint" => Some(24),
        "int" => Some(32),
        "bigint" => Some(64),
        _ => None,
    };
    if let Some(bits) = bits {
        return Integer {
            bits,
            signed: !unsigned,
        };
    }
    match kind {
        "bit" if args == Some("1") => Boolean,
        "uuid" => Uuid,
        "decimal" if !unsigned => args
            .and_then(|args| args.split_once(','))
            .and_then(|(p, s)| {
                Some(Decimal {
                    precision: Some(p.parse().ok()?),
                    scale: Some(s.parse().ok()?),
                })
            })
            .unwrap_or(Unsupported),
        "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" => Text {
            limit: if kind == "longtext" {
                None
            } else {
                column
                    .text_chars
                    .and_then(|length| u32::try_from(length).ok())
            },
        },
        "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => Bytes {
            limit: if kind == "longblob" {
                None
            } else {
                column
                    .text_bytes
                    .and_then(|length| u32::try_from(length).ok())
            },
        },
        "date" => Date,
        "datetime" | "timestamp" => Timestamp {
            fraction,
            zoned: kind == "timestamp",
        },
        // MySQL TIME is a signed duration. The shared clock type cannot preserve it.
        _ => Unsupported,
    }
}

fn describe(object: DiagramObjectRef, native: &MovementTable) -> Table {
    let columns: Vec<_> = native
        .columns
        .iter()
        .map(|column| {
            let data_type = data_type(column);
            Column {
                name: column.name.clone(),
                native_type: column.native_type.clone(),
                nullable: column.nullable,
                writable: column.writable && data_type != DataType::Unsupported,
                updatable: column.updatable && data_type != DataType::Unsupported,
                defaulted: column.defaulted,
                changes_itself: column.changes_itself,
                data_type,
            }
        })
        .collect();
    let lacks_required = columns.iter().any(|column| {
        (!column.nullable && !column.defaulted || native.primary_key.contains(&column.name))
            && !column.writable
    });
    Table {
        object,
        physical_identity: native.physical.clone(),
        revision: native.revision.clone(),
        setup_revision: None,
        columns,
        primary_key: native.primary_key.clone(),
        unique_keys: native.unique_keys.clone(),
        write_blocker: native
            .write_blocker
            .map(str::to_owned)
            .or_else(|| lacks_required.then(|| PORTABLE_INSERT_BLOCKER.into())),
        update_references: native
            .update_references
            .iter()
            .map(|reference| UpdateReference {
                through: format!(
                    "foreign key {:?} on {}.{} (ON UPDATE {})",
                    reference.constraint, reference.schema, reference.table, reference.action
                ),
                columns: reference.columns.clone(),
            })
            .chain((!native.unlisted_reference_columns.is_empty()).then(|| UpdateReference {
                through: "foreign keys in tables this account cannot see. An account with PROCESS, or with a global privilege such as SELECT on *.* that no partial revoke restricts, can list them".into(),
                columns: native.unlisted_reference_columns.clone(),
            }))
            .collect(),
        source_notice: None,
    }
}

#[async_trait::async_trait]
impl Relational for MysqlMovement {
    fn endpoint(&self) -> &MovementEndpoint {
        &self.endpoint
    }

    async fn check_current(&self) -> Result<(), String> {
        if self.workspace.is_closing() {
            return Err(STALE.into());
        }
        let owner = self.owner;
        if !self
            .profiles
            .run(move |profiles| profiles.current_revision(owner))
            .await?
        {
            return Err(STALE.into());
        }
        let state = self.workspace.workbench.state.lock().await;
        if !self.workspace.is_closing()
            && matches!(&*state, State::Mysql(c) if c.owner == owner && c.target.session_id == self.endpoint.id.session_id && c.target.database == self.endpoint.database)
        {
            Ok(())
        } else {
            Err(STALE.into())
        }
    }

    fn keeps_row_estimates(&self) -> bool {
        true
    }

    async fn estimated_rows(&self, table: &Table) -> Result<Option<u64>, String> {
        self.scoped(&table.object)?;
        let mut connection = self.fresh().await?;
        // information_schema keeps no estimate for views; they report none.
        let object = datastratum_mysql::CatalogObject {
            name: table.object.name.clone(),
            object_type: "BASE TABLE".into(),
            engine: None,
        };
        let rows = connection
            .table_grid_estimate(&object)
            .await
            .map_err(|error| metadata_error(&table.object, error))?;
        self.check_current().await?;
        Ok(rows)
    }

    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        if let Some(after) = &after {
            self.scoped(after)?;
        }
        let mut connection = self.fresh().await?;
        let page = connection
            .list_objects(after.as_ref().map(|object| object.name.as_str()))
            .await
            .map_err(|error| message(&error.to_string(), error.code, error.sqlstate.as_deref()))?;
        self.check_current().await?;
        Ok(MovementObjects {
            objects: page
                .objects
                .into_iter()
                .filter(|object| {
                    object.object_type == "BASE TABLE" && object.engine.as_deref() == Some("InnoDB")
                })
                .map(|object| DiagramObjectRef::new(&self.endpoint.database, object.name))
                .collect(),
            next_after: page
                .next
                .map(|name| DiagramObjectRef::new(&self.endpoint.database, name)),
        })
    }

    async fn inspect(&self, object: &DiagramObjectRef) -> Result<Option<Table>, String> {
        self.scoped(object)?;
        let mut connection = self.fresh().await?;
        let table = connection
            .movement_table(&object.name)
            .await
            .map_err(|error| metadata_error(object, error))?;
        self.check_current().await?;
        Ok(table.map(|table| describe(object.clone(), &table)))
    }

    async fn stream(&self, table: &Table, output: mpsc::Sender<Vec<Row>>) -> Result<(), ReadError> {
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        connection
            .movement_stream(&native, output)
            .await
            .map_err(movement_read_error)?;
        Ok(self.check_current().await?)
    }

    async fn stream_rows(
        &self,
        table: &Table,
        spool: &MovementSpool,
        output: mpsc::Sender<Vec<MovementRow>>,
    ) -> Result<(), ReadError> {
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        connection
            .movement_stream_chunked(&native, spool, output)
            .await
            .map_err(movement_read_error)?;
        Ok(self.check_current().await?)
    }

    async fn append(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
    ) -> Result<BatchWrite, String> {
        if let Some(reason) = &table.write_blocker {
            return Err(reason.clone());
        }
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        let outcome = connection
            .movement_append(&native, columns, rows, || async {
                self.check_current().await.is_ok()
            })
            .await
            .map_err(native_error)?;
        Ok(write(
            outcome,
            Some(serde_json::Value::String(table.revision.clone())),
        ))
    }

    async fn append_rows(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[MovementRow],
        spool: &MovementSpool,
    ) -> Result<BatchWrite, String> {
        if rows.iter().all(|row| row.blobs.is_empty()) {
            return self.append(table, columns, &inline_rows(rows)?).await;
        }
        if let Some(reason) = &table.write_blocker {
            return Err(reason.clone());
        }
        self.write_keyed_rows(
            table,
            &table.primary_key,
            columns,
            rows,
            MovementWriteMode::Append,
            spool,
        )
        .await
        .map(|outcome| outcome.write)
    }

    fn keyed_write_blocker(
        &self,
        table: &Table,
        _match_columns: &[String],
        mode: MovementWriteMode,
    ) -> Option<String> {
        table.write_blocker.clone().filter(|reason| {
            mode != MovementWriteMode::UpdateOnly
                || !matches!(reason.as_str(), INSERT_BLOCKER | PORTABLE_INSERT_BLOCKER)
        })
    }

    fn text_key_check_description(&self) -> Option<&'static str> {
        Some(
            "Check for duplicate mapped keys in a session-local destination table before writing rows. This check requires CREATE TEMPORARY TABLES.",
        )
    }

    async fn check_text_keys(
        &self,
        table: &Table,
        match_columns: &[String],
        keys: mpsc::Receiver<Vec<Row>>,
    ) -> Result<(), String> {
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        connection
            .movement_check_text_keys(&native, match_columns, keys)
            .await
            .map_err(|error| match error.code {
                Some(1062) => crate::data_movement::adapter::DUPLICATE_MATCH_KEY.into(),
                Some(1044 | 1142 | 1227) => format!(
                    "Checking destination text keys requires CREATE TEMPORARY TABLES. {}",
                    native_error(error)
                ),
                _ => native_error(error),
            })?;
        self.check_current().await
    }

    async fn write_keyed(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Result<KeyedWrite, String> {
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        let (outcome, dispositions) = connection
            .movement_write(&native, match_columns, columns, rows, mode, || async {
                self.check_current().await.is_ok()
            })
            .await
            .map_err(native_error)?;
        Ok(KeyedWrite {
            write: write(
                outcome,
                Some(serde_json::Value::String(table.revision.clone())),
            ),
            dispositions,
        })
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
                .write_keyed(table, match_columns, columns, &inline_rows(rows)?, mode)
                .await;
        }
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        let (outcome, dispositions) = connection
            .movement_write_chunked(
                &native,
                match_columns,
                columns,
                rows,
                mode,
                spool,
                || async { self.check_current().await.is_ok() },
            )
            .await
            .map_err(native_error)?;
        Ok(KeyedWrite {
            write: write(
                outcome,
                Some(serde_json::Value::String(table.revision.clone())),
            ),
            dispositions,
        })
    }

    async fn verify(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
        proof: &serde_json::Value,
    ) -> Result<u64, String> {
        if proof.as_str() != Some(&table.revision) {
            return Err(CHANGED.into());
        }
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        let rows = connection
            .movement_verify(&native, columns, rows)
            .await
            .map_err(native_error)?;
        self.check_current().await?;
        Ok(rows)
    }

    async fn verify_rows(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        proof: &serde_json::Value,
        equivalent_keys: bool,
        spool: &MovementSpool,
    ) -> Result<u64, String> {
        if rows.iter().all(|row| row.blobs.is_empty()) {
            let rows = inline_rows(rows)?;
            return if equivalent_keys {
                self.verify_keyed(table, match_columns, columns, &rows, proof)
                    .await
            } else {
                self.verify(table, columns, &rows, proof).await
            };
        }
        if proof.as_str() != Some(&table.revision) {
            return Err(CHANGED.into());
        }
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        let rows = connection
            .movement_verify_chunked(
                &native,
                match_columns,
                columns,
                rows,
                equivalent_keys,
                spool,
            )
            .await
            .map_err(native_error)?;
        self.check_current().await?;
        Ok(rows)
    }

    fn can_observe_destination(&self) -> bool {
        true
    }

    fn verification_authority(&self) -> Option<String> {
        Some(authority_digest(self.owner))
    }

    async fn observe_destination(
        &self,
        table: &Table,
        evidence: &Evidence,
    ) -> Result<Counts, String> {
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        let mut counts = Counts::default();
        if evidence.has_blobs() {
            connection
                .movement_observe_chunked(
                    &native,
                    &evidence.match_columns,
                    &evidence.columns,
                    &evidence.keys,
                    |row, blobs| evidence.observe_blobs(&mut counts, row, &blobs),
                )
                .await
                .map_err(native_error)?;
            return Ok(counts);
        }
        connection
            .movement_observe(
                &native,
                &evidence.match_columns,
                &evidence.columns,
                &evidence.keys,
                |row| evidence.observe(&mut counts, row),
            )
            .await
            .map_err(native_error)?;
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
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        let checked = connection
            .movement_verify_skipped(&native, match_columns, columns, rows, mode)
            .await
            .map_err(native_error)?;
        self.check_current().await?;
        Ok(checked)
    }

    async fn verify_keyed(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        proof: &serde_json::Value,
    ) -> Result<u64, String> {
        if proof.as_str() != Some(&table.revision) {
            return Err(CHANGED.into());
        }
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        let checked = connection
            .movement_verify_keyed(&native, match_columns, columns, rows)
            .await
            .map_err(native_error)?;
        self.check_current().await?;
        Ok(checked)
    }

    async fn schema(&self, table: &Table) -> Result<Schema, String> {
        let mut connection = self.fresh().await?;
        let native = self.admitted(&mut connection, table).await?;
        let definition = connection
            .movement_definition(&native)
            .await
            .map_err(|error| metadata_error(&table.object, error))?;
        self.check_current().await?;
        let defaults = definition
            .defaults
            .into_iter()
            .filter_map(|(name, expression)| {
                let column = table.columns.iter().find(|column| column.name == name)?;
                let value = default_value(&column.data_type, &expression, self.family)?;
                Some((name, value))
            })
            .collect();
        let indexes = definition
            .indexes
            .into_iter()
            .map(|index| Index {
                name: index.name,
                unique: index.unique,
                columns: index.columns,
            })
            .collect();
        let foreign_keys = definition
            .foreign_keys
            .into_iter()
            .map(|key| {
                Ok(ForeignKey {
                    name: key.name,
                    columns: key.columns,
                    target: DiagramObjectRef::new(key.schema, key.table),
                    target_columns: key.target_columns,
                    on_update: foreign_action(&key.on_update)?,
                    on_delete: foreign_action(&key.on_delete)?,
                    deferrable: false,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Schema {
            table: table.clone(),
            defaults,
            indexes,
            foreign_keys,
            issues: definition.issues,
        })
    }

    async fn apply_schema(&self, steps: &[MovementStep]) -> Result<BatchWrite, String> {
        let [step] = steps else {
            return Err("Review one native MySQL-family schema statement at a time.".into());
        };
        let statement = step
            .statement
            .as_deref()
            .ok_or("The reviewed schema statement is missing.")?;
        let mut connection = self.fresh().await?;
        self.check_current().await?;
        let outcome = connection
            .movement_ddl(statement)
            .await
            .map_err(native_error)?;
        Ok(write(outcome, None))
    }

    fn can_apply_schema(&self) -> bool {
        true
    }
}

fn write(outcome: MovementWrite, proof: Option<serde_json::Value>) -> BatchWrite {
    match outcome {
        MovementWrite::Committed => BatchWrite {
            outcome: Commit::Committed,
            proof,
            message: "The database acknowledged the change.".into(),
        },
        MovementWrite::Rejected(error) => BatchWrite {
            outcome: Commit::Rejected,
            proof: None,
            message: native_error(error),
        },
        // The protocol does not expose a per-row commit identifier. A row
        // another transaction inserted after an unconfirmed write is not proof.
        MovementWrite::Unknown(error) => BatchWrite {
            outcome: Commit::Unknown,
            proof: None,
            message: native_error(error),
        },
    }
}

fn foreign_action(action: &str) -> Result<DiagramReferentialAction, String> {
    use DiagramReferentialAction::*;
    Ok(match action {
        "NO ACTION" => NoAction,
        "RESTRICT" => Restrict,
        "CASCADE" => Cascade,
        "SET NULL" => SetNull,
        "SET DEFAULT" => SetDefault,
        _ => return Err("A foreign key uses an unknown native referential action.".into()),
    })
}

fn default_value(kind: &DataType, input: &str, family: Family) -> Option<Value> {
    let decoded;
    let is_quoted_maria = family == Family::Mariadb && input.starts_with('\'');
    let input = if is_quoted_maria {
        let quoted = input.strip_prefix('\'')?.strip_suffix('\'')?;
        if quoted.contains('\\') || quoted.replace("''", "").contains('\'') {
            return None;
        }
        decoded = quoted.replace("''", "'");
        &decoded
    } else {
        input
    };
    Some(match kind {
        DataType::Boolean if matches!(input, "0" | "1") => Value::Bool(input == "1"),
        DataType::Integer { signed: true, .. } => {
            Value::Int64(input.parse::<i64>().ok()?.to_string())
        }
        DataType::Integer { signed: false, .. } => {
            Value::UInt64(input.parse::<u64>().ok()?.to_string())
        }
        DataType::Decimal { .. }
            if input
                .strip_prefix('-')
                .unwrap_or(input)
                .chars()
                .all(|ch| ch.is_ascii_digit() || ch == '.') =>
        {
            Value::Decimal(input.into())
        }
        DataType::Text { .. } if family == Family::Mysql || is_quoted_maria => {
            Value::Text(input.into())
        }
        _ => return None,
    })
}
