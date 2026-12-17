use super::{
    State, Workbench,
    duckdb_writer::Writer,
    movement_rows::{MovementRows, Rows},
    movement_sqlite::constant,
    state_cell::StateGuard,
};
use crate::data_movement::recovery::{Counts, Evidence};
use crate::{
    data_movement::adapter::{
        BatchWrite, Column, Commit, DataType, ForeignKey, Index, KeyedWrite, ReadError, ReadLimit,
        Relational, Schema, Table,
    },
    workspaces::Workspace,
};
use datastratum_core::{
    DiagramObjectRef, DiagramReferentialAction, MovementEndpoint, MovementEngine, MovementObjects,
    MovementRow, MovementSpool, MovementStep, MovementWriteMode, Row, Value,
};
use datastratum_duckdb::{
    Selection, Session,
    movement::{Batch, BlobBatch, Outcome, Relation, StreamError},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;

struct Endpoint {
    workspace: Arc<Workspace>,
    endpoint: MovementEndpoint,
    selection: Selection,
    writer: Option<Writer>,
    revoked: Arc<AtomicBool>,
}

impl From<StreamError> for ReadError {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::Native(error) => Self::Other(error.to_string()),
            StreamError::Cell { column, bytes } => Self::Limit(ReadLimit::Cell { column, bytes }),
            StreamError::RowBytes(bytes) => Self::Limit(ReadLimit::RowBytes(bytes)),
        }
    }
}

impl Workbench {
    pub(crate) async fn movement_duckdb(
        &self,
        workspace: Arc<Workspace>,
        endpoint: MovementEndpoint,
    ) -> Result<Arc<dyn Relational>, String> {
        let state = self.state.lock().await;
        let State::Duckdb(local) = &*state else {
            return Err(closed());
        };
        if local.receipt.session_id != endpoint.id.session_id || workspace.is_closing() {
            return Err(closed());
        }
        let selection = local
            .run(|session| session.movement_selection())
            .await
            .map_err(|error| error.message)?;
        Ok(Arc::new(Endpoint {
            workspace,
            endpoint,
            selection,
            writer: local.writer.clone(),
            revoked: local.revoked.clone(),
        }))
    }
}

fn closed() -> String {
    "The selected DuckDB or Parquet source has ended.".into()
}

fn data_type(name: &str) -> DataType {
    use DataType::*;
    let integer = |bits, signed| Integer { bits, signed };
    match name {
        "BOOLEAN" => Boolean,
        "TINYINT" => integer(8, true),
        "SMALLINT" => integer(16, true),
        "INTEGER" => integer(32, true),
        "BIGINT" => integer(64, true),
        "UTINYINT" => integer(8, false),
        "USMALLINT" => integer(16, false),
        "UINTEGER" => integer(32, false),
        "UBIGINT" => integer(64, false),
        "FLOAT" => Float { bits: 32 },
        "DOUBLE" => Float { bits: 64 },
        "VARCHAR" => Text { limit: None },
        "BLOB" => Bytes { limit: None },
        "DATE" => Date,
        "TIME" => Time {
            fraction: 6,
            zoned: false,
        },
        "TIME_NS" => Time {
            fraction: 9,
            zoned: false,
        },
        "TIME WITH TIME ZONE" => Time {
            fraction: 6,
            zoned: true,
        },
        "TIMESTAMP" => Timestamp {
            fraction: 6,
            zoned: false,
        },
        "TIMESTAMP_MS" => Timestamp {
            fraction: 3,
            zoned: false,
        },
        "TIMESTAMP_S" => Timestamp {
            fraction: 0,
            zoned: false,
        },
        "TIMESTAMP_NS" => Timestamp {
            fraction: 9,
            zoned: false,
        },
        "TIMESTAMP WITH TIME ZONE" => Timestamp {
            fraction: 6,
            zoned: true,
        },
        "UUID" => Uuid,
        "JSON" => Json,
        _ => name
            .strip_prefix("DECIMAL(")
            .and_then(|body| body.strip_suffix(')'))
            .and_then(|body| body.split_once(','))
            .and_then(|(p, s)| {
                Some(Decimal {
                    precision: Some(p.parse().ok()?),
                    scale: Some(s.parse().ok()?),
                })
            })
            .unwrap_or(Unsupported),
    }
}

impl Endpoint {
    async fn owner(&self) -> Result<StateGuard<'_>, String> {
        let state = self.workspace.workbench.state.lock().await;
        if self.workspace.is_closing()
            || self.revoked.load(Ordering::Acquire)
            || !matches!(&*state, State::Duckdb(local) if local.receipt.session_id == self.endpoint.id.session_id)
        {
            return Err(closed());
        }
        Ok(state)
    }

    fn table(&self, relation: &Relation) -> Table {
        Table {
            object: relation.object.clone(),
            physical_identity: relation.physical_identity.clone(),
            revision: relation.revision.clone(),
            setup_revision: None,
            columns: relation
                .columns
                .iter()
                .map(|column| Column {
                    name: column.name.clone(),
                    native_type: column.native_type.clone(),
                    data_type: data_type(&column.native_type),
                    nullable: column.nullable,
                    writable: !column.generated,
                    updatable: !column.generated,
                    defaulted: column.default.is_some(),
                    changes_itself: column.generated,
                })
                .collect(),
            primary_key: relation.primary_key.clone(),
            unique_keys: Vec::new(),
            write_blocker: self.endpoint.write_blocker.clone().or_else(|| {
                (!relation.supports_text_match()).then(|| "A DuckDB table with a text match key and a declared collation has no verified index equality for movement.".into())
            }),
            // DuckDB rejects foreign keys with CASCADE, SET NULL or SET DEFAULT.
            update_references: Vec::new(),
            source_notice: None,
        }
    }

    async fn read<T: Send + 'static, E: From<String> + Send + 'static>(
        &self,
        operation: impl FnOnce(Session) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E> {
        self.check_current().await?;
        let selection = self.selection.clone();
        let active = self.revoked.clone();
        tokio::task::spawn_blocking(move || {
            if active.load(Ordering::Acquire) {
                return Err(closed().into());
            }
            operation(selection.open().map_err(|error| error.to_string())?)
        })
        .await
        .map_err(|_| closed())?
    }

    async fn write<T: Send + 'static>(
        &self,
        operation: impl FnOnce(Writer) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let _owner = self.owner().await?;
        let writer = self
            .writer
            .clone()
            .ok_or_else(|| "The selected DuckDB source is read-only.".to_owned())?;
        let active = self.revoked.clone();
        let workspace = self.workspace.clone();
        tokio::task::spawn_blocking(move || {
            if workspace.is_closing() || active.load(Ordering::Acquire) {
                return Err(closed());
            }
            operation(writer)
        })
        .await
        .map_err(|_| closed())?
    }

    async fn resolve(&self, table: &Table) -> Result<Relation, String> {
        let object = table.object.clone();
        let relation = self
            .read(move |session| {
                session
                    .movement_inspect(&object)
                    .map_err(|error| error.to_string())
            })
            .await?
            .ok_or_else(|| "The selected DuckDB table disappeared.".to_owned())?;
        if &self.table(&relation) != table {
            return Err("The selected DuckDB table definition changed.".into());
        }
        Ok(relation)
    }
}

fn receipt(outcome: Outcome, proof: Option<serde_json::Value>) -> BatchWrite {
    match outcome {
        Outcome::Committed => BatchWrite {
            outcome: Commit::Committed,
            proof,
            message: "DuckDB confirmed the commit.".into(),
        },
        Outcome::Unknown => BatchWrite {
            outcome: Commit::Unknown,
            proof,
            message: "The isolated DuckDB writer did not confirm the transaction.".into(),
        },
    }
}

#[async_trait::async_trait]
impl Relational for Endpoint {
    fn endpoint(&self) -> &MovementEndpoint {
        &self.endpoint
    }

    fn local_file_identity(&self) -> Option<[u8; 24]> {
        let (device, file) = self.selection.identity();
        let mut identity = [0; 24];
        identity[..8].copy_from_slice(&device.to_be_bytes());
        identity[8..].copy_from_slice(&file.to_be_bytes());
        Some(identity)
    }

    async fn check_current(&self) -> Result<(), String> {
        let _owner = self.owner().await?;
        let selection = self.selection.clone();
        tokio::task::spawn_blocking(move || selection.status().map_err(|error| error.to_string()))
            .await
            .map_err(|_| closed())?
    }

    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        self.read(move |session| {
            session
                .movement_list(after.as_ref())
                .map_err(|error| error.to_string())
        })
        .await
    }

    async fn inspect(&self, object: &DiagramObjectRef) -> Result<Option<Table>, String> {
        let object = object.clone();
        self.read(move |session| {
            session
                .movement_inspect(&object)
                .map_err(|error| error.to_string())
        })
        .await
        .map(|relation| relation.as_ref().map(|relation| self.table(relation)))
    }

    async fn stream(&self, table: &Table, output: mpsc::Sender<Vec<Row>>) -> Result<(), ReadError> {
        let relation = self.resolve(table).await?;
        let active = self.revoked.clone();
        self.read(move |session| {
            let mut rows = Rows::new(output);
            session.movement_stream_with_limits(&relation, |row| {
                if active.load(Ordering::Acquire) {
                    return Err(closed().into());
                }
                rows.push(row)
            })?;
            rows.flush()
        })
        .await
    }

    async fn stream_rows(
        &self,
        table: &Table,
        spool: &MovementSpool,
        output: mpsc::Sender<Vec<MovementRow>>,
    ) -> Result<(), ReadError> {
        let relation = self.resolve(table).await?;
        let active = self.revoked.clone();
        let spool = spool.clone();
        self.read(move |session| {
            let mut rows = MovementRows::default();
            let send = |page| {
                output
                    .blocking_send(page)
                    .map_err(|_| ReadError::Other("The transfer stopped receiving rows.".into()))
            };
            session.movement_blob_stream(&relation, &spool, |row| {
                if active.load(Ordering::Acquire) {
                    return Err(closed().into());
                }
                for page in rows.push(row)? {
                    send(page)?;
                }
                Ok::<_, ReadError>(())
            })?;
            if let Some(page) = rows.take() {
                send(page)?;
            }
            Ok(())
        })
        .await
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
        self.write_keyed_rows(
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
        let [row] = rows else {
            return Err("DuckDB large-value writes require a single row per transaction.".into());
        };
        if match_columns != table.primary_key {
            return Err("The reviewed DuckDB key changed.".into());
        }
        let relation = self.resolve(table).await?;
        let proof = serde_json::Value::String(relation.revision.clone());
        let batch = BlobBatch {
            relation,
            columns: columns.to_vec(),
            row: row.clone(),
        };
        let spool = spool.clone();
        let (outcome, dispositions) = self
            .write(move |writer| {
                writer
                    .write_movement_blob(batch, mode, &spool)
                    .map_err(|error| error.message)
            })
            .await?;
        let mut write = receipt(outcome, Some(proof));
        if mode != MovementWriteMode::Append && write.outcome == Commit::Unknown {
            write.proof = None;
        }
        Ok(KeyedWrite {
            write,
            dispositions,
        })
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
            return Err("The reviewed DuckDB key changed.".into());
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
        let [row] = rows else {
            return Err("DuckDB large-value verification requires a single row.".into());
        };
        let relation = self.resolve(table).await?;
        if proof.as_str() != Some(relation.revision.as_str()) {
            return Err(
                "The DuckDB write evidence does not belong to this table definition.".into(),
            );
        }
        let batch = BlobBatch {
            relation,
            columns: columns.to_vec(),
            row: row.clone(),
        };
        let spool = spool.clone();
        self.write(move |writer| {
            writer
                .verify_movement_blob(batch, &spool)
                .map_err(|error| error.message)
        })
        .await
    }

    async fn append(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
    ) -> Result<BatchWrite, String> {
        let relation = self.resolve(table).await?;
        let proof = serde_json::Value::String(relation.revision.clone());
        let batch = Batch {
            relation,
            columns: columns.to_vec(),
            rows: rows.to_vec(),
        };
        let outcome = self
            .write(move |writer| writer.append_movement(batch).map_err(|error| error.message))
            .await?;
        Ok(receipt(outcome, Some(proof)))
    }

    fn keyed_write_blocker(
        &self,
        table: &Table,
        match_columns: &[String],
        _mode: MovementWriteMode,
    ) -> Option<String> {
        if match_columns != table.primary_key {
            return Some(
                "This destination requires its native primary key for the selected write mode."
                    .into(),
            );
        }
        table.write_blocker.clone()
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
        let relation = self.resolve(table).await?;
        let proof = serde_json::Value::String(relation.revision.clone());
        let batch = Batch {
            relation,
            columns: columns.to_vec(),
            rows: rows.to_vec(),
        };
        let (outcome, dispositions) = self
            .write(move |writer| {
                writer
                    .write_movement(batch, mode)
                    .map_err(|error| error.message)
            })
            .await?;
        Ok(KeyedWrite {
            write: receipt(outcome, Some(proof)),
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
        let relation = self.resolve(table).await?;
        if proof.as_str() != Some(relation.revision.as_str()) {
            return Err(
                "The DuckDB write evidence does not belong to this table definition.".into(),
            );
        }
        let batch = Batch {
            relation,
            columns: columns.to_vec(),
            rows: rows.to_vec(),
        };
        self.write(move |writer| writer.verify_movement(batch).map_err(|error| error.message))
            .await
    }

    fn can_observe_destination(&self) -> bool {
        self.endpoint.engine == MovementEngine::Duckdb
    }

    async fn observe_destination(
        &self,
        table: &Table,
        evidence: &Evidence,
    ) -> Result<Counts, String> {
        if evidence.match_columns != table.primary_key {
            return Err(
                "The retained DuckDB match columns differ from the native primary key.".into(),
            );
        }
        let relation = self.resolve(table).await?;
        let columns = evidence.columns.clone();
        let keys = evidence.keys.clone();
        if evidence.has_blobs() {
            let mut counts = Counts::default();
            for (index, key) in keys.into_iter().enumerate() {
                let relation = relation.clone();
                let columns = columns.clone();
                let positions = evidence.blob_positions(index).to_vec();
                let (row, blobs) = if self.writer.is_some() {
                    self.write(move |writer| {
                        writer
                            .observe_movement_blob(relation, columns, key, positions)
                            .map_err(|error| error.message)
                    })
                    .await?
                } else {
                    self.read(move |session| {
                        session
                            .movement_observe_blob(&relation, &columns, &key, &positions)
                            .map_err(|error| error.to_string())
                    })
                    .await?
                };
                evidence.observe_blobs(&mut counts, row, &blobs);
            }
            return Ok(counts);
        }
        let observed = if self.writer.is_some() {
            self.write(move |writer| {
                writer
                    .observe_movement(relation, columns, keys)
                    .map_err(|error| error.message)
            })
            .await?
        } else {
            self.read(move |session| {
                session
                    .movement_observe(&relation, &columns, &keys)
                    .map_err(|error| error.to_string())
            })
            .await?
        };
        let mut counts = Counts::default();
        for row in observed {
            evidence.observe(&mut counts, row);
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
        let relation = self.resolve(table).await?;
        let batch = Batch {
            relation,
            columns: columns.to_vec(),
            rows: rows.to_vec(),
        };
        self.write(move |writer| {
            writer
                .read_movement(batch, Some(mode))
                .map_err(|error| error.message)
        })
        .await
    }

    async fn schema(&self, table: &Table) -> Result<Schema, String> {
        let relation = self.resolve(table).await?;
        let descriptor = table.clone();
        self.read(move |session| {
            let source = session
                .movement_schema(&relation)
                .map_err(|error| error.to_string())?;
            let mut issues = source.issues;
            let mut defaults = Vec::new();
            for column in relation.columns {
                if let Some(expression) = column.default {
                    let kind = data_type(&column.native_type);
                    let value = match kind {
                        DataType::Boolean if expression.eq_ignore_ascii_case("true") => {
                            Some(Value::Bool(true))
                        }
                        DataType::Boolean if expression.eq_ignore_ascii_case("false") => {
                            Some(Value::Bool(false))
                        }
                        _ => constant(&expression, kind),
                    };
                    if let Some(value) = value {
                        defaults.push((column.name, value));
                    } else {
                        issues.push(format!(
                            "DuckDB column {} uses a default without an exact portable literal.",
                            column.name
                        ));
                    }
                }
            }
            Ok(Schema {
                table: descriptor,
                defaults,
                issues,
                indexes: source
                    .indexes
                    .into_iter()
                    .map(|index| Index {
                        name: index.name,
                        columns: index.columns,
                        unique: index.unique,
                    })
                    .collect(),
                foreign_keys: source
                    .foreign_keys
                    .into_iter()
                    .map(|key| ForeignKey {
                        name: key.name,
                        columns: key.columns,
                        target: key.target,
                        target_columns: key.target_columns,
                        on_update: DiagramReferentialAction::NoAction,
                        on_delete: DiagramReferentialAction::NoAction,
                        deferrable: false,
                    })
                    .collect(),
            })
        })
        .await
    }

    async fn apply_schema(&self, steps: &[MovementStep]) -> Result<BatchWrite, String> {
        let sql = steps
            .iter()
            .map(|step| {
                step.statement
                    .clone()
                    .ok_or_else(|| "A reviewed DuckDB schema statement is missing.".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(receipt(
            self.write(move |writer| {
                writer
                    .apply_movement_schema(sql)
                    .map_err(|error| error.message)
            })
            .await?,
            None,
        ))
    }

    fn can_apply_schema(&self) -> bool {
        self.writer.is_some()
    }
}
