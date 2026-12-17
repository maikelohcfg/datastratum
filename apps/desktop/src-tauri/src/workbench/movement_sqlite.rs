use super::{
    State, Workbench,
    movement_rows::{MovementRows, Rows},
    state_cell::StateGuard,
};
use crate::data_movement::recovery::{Counts, Evidence};
use crate::{
    data_movement::adapter::{
        BatchWrite, Column, Commit, DataType, ForeignKey, Index, KeyedWrite, ReadError, ReadLimit,
        Relational, Schema, Table, UpdateReference,
    },
    workspaces::Workspace,
};
use datastratum_core::{
    DiagramObjectRef, MovementEndpoint, MovementObjects, MovementRow, MovementSpool, MovementStep,
    MovementWriteMode, Row, Value,
};
use datastratum_sqlite::movement::{Movement, Outcome, Relation, StreamError};
use std::sync::Arc;
use tokio::sync::mpsc;

struct Endpoint {
    workspace: Arc<Workspace>,
    endpoint: MovementEndpoint,
    movement: Movement,
}

impl From<StreamError> for ReadError {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::Native(reason) => Self::Other(reason),
            StreamError::Cell { column, bytes } => Self::Limit(ReadLimit::Cell { column, bytes }),
            StreamError::RowBytes(bytes) => Self::Limit(ReadLimit::RowBytes(bytes)),
        }
    }
}

impl Workbench {
    pub(crate) async fn movement_sqlite(
        &self,
        workspace: Arc<Workspace>,
        endpoint: MovementEndpoint,
    ) -> Result<Arc<dyn Relational>, String> {
        let state = self.state.lock().await;
        let State::Sqlite(local) = &*state else {
            return Err(closed());
        };
        if local.receipt.sample
            || local.receipt.session_id != endpoint.id.session_id
            || workspace.is_closing()
        {
            return Err(closed());
        }
        let file = local.file.clone();
        let movement =
            tokio::task::spawn_blocking(move || file.lock().map_err(|_| closed())?.movement())
                .await
                .map_err(|_| closed())??;
        Ok(Arc::new(Endpoint {
            workspace,
            endpoint,
            movement,
        }))
    }
}

fn closed() -> String {
    "The selected SQLite file session has ended.".into()
}

fn data_type(native: &str) -> DataType {
    let name = native.to_ascii_uppercase();
    if name.contains("INT") {
        DataType::Integer {
            bits: 64,
            signed: true,
        }
    } else if ["CHAR", "CLOB", "TEXT"]
        .iter()
        .any(|token| name.contains(token))
    {
        DataType::Text { limit: None }
    } else if name == "BLOB" {
        DataType::Bytes { limit: None }
    } else if ["REAL", "FLOA", "DOUB"]
        .iter()
        .any(|token| name.contains(token))
    {
        DataType::Float { bits: 64 }
    } else {
        DataType::Unsupported
    }
}

impl Endpoint {
    async fn owner(&self) -> Result<StateGuard<'_>, String> {
        let state = self.workspace.workbench.state.lock().await;
        if self.workspace.is_closing()
            || !matches!(&*state, State::Sqlite(local) if local.receipt.session_id == self.endpoint.id.session_id)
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
            setup_revision: Some(relation.setup_revision.clone()),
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
            unique_keys: relation.unique_keys.clone(),
            write_blocker: self
                .endpoint
                .write_blocker
                .clone()
                .or_else(|| relation.write_blocker.clone()),
            update_references: relation
                .update_references
                .iter()
                .map(|reference| UpdateReference {
                    through: format!(
                        "a foreign key on table {:?} (ON UPDATE {})",
                        reference.table, reference.action
                    ),
                    columns: reference.columns.clone(),
                })
                .collect(),
            source_notice: None,
        }
    }

    async fn run<T: Send + 'static, E: From<String> + Send + 'static>(
        &self,
        work: impl FnOnce(Movement) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E> {
        let movement = self.movement.clone();
        self.check_current().await?;
        tokio::task::spawn_blocking(move || work(movement))
            .await
            .map_err(|_| closed())?
    }

    async fn write<T: Send + 'static>(
        &self,
        operation: impl FnOnce(Movement) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let _owner = self.owner().await?;
        let workspace = self.workspace.clone();
        let movement = self.movement.clone();
        tokio::task::spawn_blocking(move || {
            if workspace.is_closing() {
                return Err(closed());
            }
            operation(movement)
        })
        .await
        .map_err(|_| closed())?
    }

    async fn resolve(&self, table: &Table) -> Result<Relation, String> {
        let object = table.object.clone();
        let relation = self
            .run(move |movement| movement.inspect(&object))
            .await?
            .ok_or_else(|| "The selected SQLite table disappeared.".to_owned())?;
        if &self.table(&relation) != table {
            return Err("The selected SQLite table definition changed.".into());
        }
        Ok(relation)
    }
}

fn receipt(outcome: Outcome, proof: Option<serde_json::Value>) -> BatchWrite {
    match outcome {
        Outcome::Committed => BatchWrite {
            outcome: Commit::Committed,
            proof,
            message: "SQLite confirmed the commit.".into(),
        },
        Outcome::Unknown {
            message,
            observed_before_commit,
        } => BatchWrite {
            outcome: Commit::Unknown,
            proof: proof.filter(|_| observed_before_commit),
            message,
        },
    }
}

#[async_trait::async_trait]
impl Relational for Endpoint {
    fn endpoint(&self) -> &MovementEndpoint {
        &self.endpoint
    }

    fn local_file_identity(&self) -> Option<[u8; 24]> {
        Some(self.movement.file_identity())
    }

    async fn check_current(&self) -> Result<(), String> {
        let _owner = self.owner().await?;
        let movement = self.movement.clone();
        tokio::task::spawn_blocking(move || movement.check())
            .await
            .map_err(|_| closed())?
    }

    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        self.run(move |movement| movement.list(after.as_ref()))
            .await
    }

    async fn inspect(&self, table: &DiagramObjectRef) -> Result<Option<Table>, String> {
        let object = table.clone();
        Ok(self
            .run(move |movement| movement.inspect(&object))
            .await?
            .as_ref()
            .map(|relation| self.table(relation)))
    }

    async fn stream(&self, table: &Table, output: mpsc::Sender<Vec<Row>>) -> Result<(), ReadError> {
        let relation = self.resolve(table).await?;
        self.run(move |movement| {
            let mut rows = Rows::new(output);
            movement.stream_with_limits(&relation, |row| rows.push(row))?;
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
        let spool = spool.clone();
        self.run(move |movement| {
            let mut rows = MovementRows::default();
            let send = |page| {
                output
                    .blocking_send(page)
                    .map_err(|_| ReadError::Other("The transfer stopped receiving rows.".into()))
            };
            movement.stream_rows(&relation, &spool, |row| {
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
            return Err("SQLite large-value writes require a single row per transaction.".into());
        };
        let relation = self.resolve(table).await?;
        let proof = serde_json::Value::String(relation.revision.clone());
        let match_columns = match_columns.to_vec();
        let columns = columns.to_vec();
        let row = row.clone();
        let spool = spool.clone();
        let (outcome, disposition) = self
            .write(move |movement| {
                movement.write_blob_row(&relation, &match_columns, &columns, &row, mode, &spool)
            })
            .await?;
        let mut write = receipt(outcome, Some(proof));
        if mode != MovementWriteMode::Append && write.outcome == Commit::Unknown {
            write.proof = None;
        }
        Ok(KeyedWrite {
            write,
            dispositions: vec![disposition],
        })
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
            let rows = rows
                .iter()
                .map(|row| row.values.clone())
                .collect::<Vec<_>>();
            return if equivalent_keys {
                self.verify_keyed(table, match_columns, columns, &rows, proof)
                    .await
            } else {
                self.verify(table, columns, &rows, proof).await
            };
        }
        let [row] = rows else {
            return Err("SQLite large-value verification requires a single row.".into());
        };
        let relation = self.resolve(table).await?;
        if proof.as_str() != Some(relation.revision.as_str()) {
            return Err(
                "The SQLite write evidence does not belong to this table definition.".into(),
            );
        }
        let match_columns = match_columns.to_vec();
        let columns = columns.to_vec();
        let row = row.clone();
        let spool = spool.clone();
        self.run(move |movement| {
            movement
                .verify_blob_row(
                    &relation,
                    &match_columns,
                    &columns,
                    &row,
                    equivalent_keys,
                    &spool,
                )
                .map(u64::from)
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
        let columns = columns.to_vec();
        let rows = rows.to_vec();
        let outcome = self
            .write(move |movement| movement.append(&relation, &columns, &rows))
            .await?;
        Ok(receipt(outcome, Some(proof)))
    }

    fn keyed_write_blocker(
        &self,
        table: &Table,
        _match_columns: &[String],
        _mode: MovementWriteMode,
    ) -> Option<String> {
        table.write_blocker.clone()
    }

    fn text_key_check_description(&self) -> Option<&'static str> {
        Some(
            "Check for duplicate mapped keys in a private local index using the destination collations before writing rows.",
        )
    }

    async fn check_text_keys(
        &self,
        table: &Table,
        match_columns: &[String],
        mut keys: mpsc::Receiver<Vec<Row>>,
    ) -> Result<(), String> {
        let relation = self.resolve(table).await?;
        let match_columns = match_columns.to_vec();
        self.run(move |movement| {
            movement.check_match_keys(&relation, &match_columns, || keys.blocking_recv())
        })
        .await
    }

    async fn write_keyed(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Result<KeyedWrite, String> {
        let relation = self.resolve(table).await?;
        let match_columns = match_columns.to_vec();
        let columns = columns.to_vec();
        let rows = rows.to_vec();
        let proof = serde_json::Value::String(relation.revision.clone());
        let (outcome, dispositions) = self
            .write(move |movement| {
                movement.write_keyed(&relation, &match_columns, &columns, &rows, mode)
            })
            .await?;
        let mut write = receipt(outcome, Some(proof));
        if write.outcome == Commit::Unknown {
            write.proof = None;
        }
        Ok(KeyedWrite {
            write,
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
                "The SQLite write evidence does not belong to this table definition.".into(),
            );
        }
        let columns = columns.to_vec();
        let rows = rows.to_vec();
        self.run(move |movement| movement.verify(&relation, &columns, &rows))
            .await
    }

    fn can_observe_destination(&self) -> bool {
        true
    }

    async fn observe_destination(
        &self,
        table: &Table,
        evidence: &Evidence,
    ) -> Result<Counts, String> {
        let relation = self.resolve(table).await?;
        let evidence = evidence.clone();
        self.run(move |movement| {
            let mut counts = Counts::default();
            if evidence.has_blobs() {
                let positions = (0..evidence.keys.len())
                    .map(|i| evidence.blob_positions(i).to_vec())
                    .collect::<Vec<_>>();
                movement.observe_blob_rows(
                    &relation,
                    &evidence.match_columns,
                    &evidence.columns,
                    &evidence.keys,
                    &positions,
                    |row, blobs| evidence.observe_blobs(&mut counts, row, blobs),
                )?;
                return Ok(counts);
            }
            movement.observe_destination(
                &relation,
                &evidence.match_columns,
                &evidence.columns,
                &evidence.keys,
                |row| evidence.observe(&mut counts, row),
            )?;
            Ok(counts)
        })
        .await
    }

    async fn verify_skipped(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Result<u64, String> {
        let relation = self.resolve(table).await?;
        let match_columns = match_columns.to_vec();
        let columns = columns.to_vec();
        let rows = rows.to_vec();
        self.run(move |movement| {
            movement.verify_skipped(&relation, &match_columns, &columns, &rows, mode)
        })
        .await
    }

    async fn verify_keyed(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        proof: &serde_json::Value,
    ) -> Result<u64, String> {
        let relation = self.resolve(table).await?;
        if proof.as_str() != Some(relation.revision.as_str()) {
            return Err(
                "The SQLite write evidence does not belong to this table definition.".into(),
            );
        }
        let match_columns = match_columns.to_vec();
        let columns = columns.to_vec();
        let rows = rows.to_vec();
        self.run(move |movement| movement.verify_keyed(&relation, &match_columns, &columns, &rows))
            .await
    }

    async fn schema(&self, table: &Table) -> Result<Schema, String> {
        let relation = self.resolve(table).await?;
        let descriptor = table.clone();
        self.run(move |movement| {
            let source = movement.schema(&relation)?;
            let mut issues = source.issues;
            let mut defaults = Vec::new();
            for column in relation.columns {
                if let Some(default) = column.default {
                    if let Some(value) = constant(&default, data_type(&column.native_type)) {
                        defaults.push((column.name, value));
                    } else {
                        issues.push(format!(
                            "SQLite column {} uses a default without an exact portable literal.",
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
                        on_update: key.on_update,
                        on_delete: key.on_delete,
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
                    .ok_or_else(|| "A reviewed SQLite schema statement is missing.".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(receipt(
            self.write(move |movement| movement.apply_schema(&sql))
                .await?,
            None,
        ))
    }

    fn can_apply_schema(&self) -> bool {
        self.endpoint.write_blocker.is_none()
    }
}

pub(super) fn constant(text: &str, kind: DataType) -> Option<Value> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("NULL") {
        return Some(Value::Null);
    }
    match kind {
        DataType::Integer { .. } => text
            .parse::<i64>()
            .ok()
            .map(|value| Value::Int64(value.to_string())),
        DataType::Text { .. } => {
            let text = text.strip_prefix('\'')?.strip_suffix('\'')?;
            let unescaped = text.replace("''", "'");
            (unescaped.replace('\'', "''") == text).then_some(Value::Text(unescaped))
        }
        _ => None,
    }
}
