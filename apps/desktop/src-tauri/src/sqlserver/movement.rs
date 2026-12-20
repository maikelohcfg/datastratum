use super::{GONE, SqlServer, grid::same_target, tab};
use crate::data_movement::adapter::{
    BatchWrite, Column, Commit, DataType, ForeignKey, Index, KeyedWrite, PAGE_BYTES, ReadError,
    ReadLimit, Relational, RowDisposition, Schema, Table, UpdateReference,
};
use crate::data_movement::recovery::{Counts, Evidence, authority_digest};
use crate::workbench::movement_rows::MovementRows;
use crate::workbench::sqlserver::SavedSqlServer;
use crate::workspaces::Workspace;
use datastratum_core::{
    DiagramObjectRef, DiagramReferentialAction, MovementEndpoint, MovementEndpointId,
    MovementEngine, MovementObjects, MovementRow, MovementSpool, MovementStep, MovementWriteMode,
    Row, TableApplyState, Value,
};
use datastratum_sqlserver::{
    CatalogColumn, Identity, Session,
    grid::{GridPlan, GridTable, MovementCommit, MovementGuards, MovementReadError},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::{OwnedSemaphorePermit, mpsc};
use uuid::Uuid;

const STALE: &str = "The SQL Server movement endpoint changed. Review from the current connection.";
const INSERT_BLOCKER: &str =
    "This SQL Server table cannot accept reviewed inserts under the current role.";
pub(crate) const TRIGGERS: &str = "This SQL Server table has triggers, which could change the copied rows or other tables. Copy into a table without triggers.";
pub(crate) const HIDDEN_TRIGGERS: &str = "This login cannot see whether the SQL Server table has triggers, which could change the copied rows or other tables. Use a login with VIEW DEFINITION on the table, such as its owner.";

/// Triggers block every write mode. Missing insert permission blocks inserts.
fn write_blocker(guards: &MovementGuards, can_insert: bool) -> Option<String> {
    if guards.triggers {
        Some(TRIGGERS.into())
    } else if !guards.triggers_visible {
        Some(HIDDEN_TRIGGERS.into())
    } else {
        (!can_insert).then(|| INSERT_BLOCKER.into())
    }
}

/// Update only needs no insert permission, but triggers still fire.
fn mode_blocker(blocker: Option<&str>, mode: MovementWriteMode) -> Option<String> {
    match blocker {
        Some(INSERT_BLOCKER) if mode == MovementWriteMode::UpdateOnly => None,
        other => other.map(str::to_owned),
    }
}

fn source_notice(guards: &MovementGuards, target: &DiagramObjectRef) -> Option<String> {
    (!guards.policies_visible).then(|| {
        format!(
            "This login cannot see SQL Server security policies, so DataStratum cannot tell whether row-level security hides rows of {}.{} from it. Only a sysadmin or the database owner (dbo) can check this, because a DENY on a schema can hide its policies from other logins.",
            target.schema, target.name
        )
    })
}

/// A guard query that fails ends the review. It never counts as a pass.
fn guard_error(target: &DiagramObjectRef, error: datastratum_sqlserver::Error) -> String {
    format!(
        "SQL Server could not report the foreign keys, triggers and security policies of {}.{}, so the transfer cannot be reviewed. {}",
        target.schema,
        target.name,
        message(error)
    )
}

pub(crate) fn row_filter_refusal(target: &DiagramObjectRef, policy: &str) -> String {
    format!(
        "The SQL Server security policy {policy} filters rows of {}.{}, so a transfer cannot prove that it reads or verifies every row. Turn the policy off for the transfer, or use a table without a filter predicate.",
        target.schema, target.name
    )
}

/// Whether a window's SQL Server editor is offered as a launcher endpoint: one of the
/// window's own, without a saved connection, and not kept for an export after a
/// reload, which only the replaced page knew and which refuses its session.
fn launcher_endpoint(own: bool, saved: bool, kept_for_export: bool) -> bool {
    own && !saved && !kept_for_export
}

struct Adapter {
    state: SqlServer,
    owner: String,
    endpoint: MovementEndpoint,
    session: Uuid,
    identity: Identity,
    topology: (String, String),
    catalog: Option<(Arc<Workspace>, SavedSqlServer)>,
}

impl SqlServer {
    pub(crate) fn movement_endpoints(
        &self,
        owner: &str,
        workspace_id: &str,
    ) -> Vec<MovementEndpoint> {
        let Ok(editors) = self.editors() else {
            return Vec::new();
        };
        let mut endpoints = editors
            .iter()
            .filter(|(_, editor)| {
                launcher_endpoint(
                    editor.owner == owner,
                    editor.saved.is_some(),
                    editor.kept_for_export,
                ) && editor
                    .connection
                    .try_lock()
                    .map_or(true, |session| session.is_open())
            })
            .map(|(id, editor)| MovementEndpoint {
                id: MovementEndpointId {
                    workspace_id: workspace_id.into(),
                    session_id: id.to_string(),
                },
                engine: MovementEngine::Sqlserver,
                name: format!("SQL Server · SPID {}", editor.identity.spid),
                database: editor.identity.database.clone(),
                environment: "Launcher".into(),
                write_blocker: None,
                setup_binding: None,
            })
            .collect::<Vec<_>>();
        endpoints.sort_by(|left, right| left.name.cmp(&right.name));
        endpoints
    }

    pub(crate) async fn movement_relational(
        &self,
        owner: &str,
        endpoint: MovementEndpoint,
    ) -> Result<Arc<dyn Relational>, String> {
        let session = Uuid::parse_str(&endpoint.id.session_id).map_err(|_| STALE)?;
        let identity = {
            let editors = self.editors().map_err(|error| error.message())?;
            let editor = tab(&editors, session, owner).map_err(|error| error.message())?;
            if editor.identity.database != endpoint.database {
                return Err(STALE.into());
            }
            editor.identity.clone()
        };
        let _permit = self
            .movement_connections
            .clone()
            .try_acquire_owned()
            .map_err(|_| "SQL Server movement connections are busy.")?;
        let mut source = self
            .session(session, owner)
            .map_err(|error| error.message())?;
        let topology = source.movement_database().await.map_err(message)?;
        drop(source);
        Ok(Arc::new(Adapter {
            state: self.clone(),
            owner: owner.into(),
            endpoint,
            session,
            identity,
            topology,
            catalog: None,
        }))
    }

    pub(crate) async fn movement_saved_catalog(
        &self,
        owner: &str,
        endpoint: MovementEndpoint,
        workspace: Arc<Workspace>,
        catalog: SavedSqlServer,
    ) -> Result<Arc<dyn Relational>, String> {
        if workspace.is_closing()
            || endpoint.id.session_id != catalog.catalog.to_string()
            || catalog.identity.database != endpoint.database
        {
            return Err(STALE.into());
        }
        let _permit = self
            .movement_connections
            .clone()
            .try_acquire_owned()
            .map_err(|_| "SQL Server movement connections are busy.")?;
        let mut source = catalog.open().await?;
        let topology = source.movement_database().await.map_err(message)?;
        catalog.check()?;
        if workspace.is_closing() {
            return Err(STALE.into());
        }
        Ok(Arc::new(Adapter {
            state: self.clone(),
            owner: owner.into(),
            session: catalog.catalog,
            identity: catalog.identity.clone(),
            endpoint,
            topology,
            catalog: Some((workspace, catalog)),
        }))
    }
}

fn message(error: datastratum_sqlserver::Error) -> String {
    error.to_string()
}

impl Adapter {
    async fn connect(&self) -> Result<(Session, OwnedSemaphorePermit), String> {
        self.check_current().await?;
        let permit = self
            .state
            .movement_connections
            .clone()
            .try_acquire_owned()
            .map_err(|_| "SQL Server movement connections are busy.")?;
        let mut connection = match &self.catalog {
            Some((_, catalog)) => catalog.open().await?,
            None => self
                .state
                .open_fresh(self.session, &self.owner)
                .await
                .map_err(|error| error.message())?,
        };
        if !same_target(&self.identity, connection.identity())
            || connection.movement_database().await.map_err(message)? != self.topology
        {
            return Err(STALE.into());
        }
        self.check_current().await?;
        Ok((connection, permit))
    }

    async fn table(
        &self,
        connection: &mut Session,
        target: &DiagramObjectRef,
    ) -> Result<Option<(GridTable, Table)>, String> {
        let page = connection
            .objects_matching(0, 100, &target.name, Some(&target.schema), true)
            .await
            .map_err(message)?;
        let Some(item) = page.items.into_iter().find(|item| {
            item.schema == target.schema && item.name == target.name && item.kind == "table"
        }) else {
            return Ok(None);
        };
        let native = connection.grid_table(item.id).await.map_err(message)?;
        let detail = native.info(
            String::new(),
            String::new(),
            self.identity.database_user.clone(),
        );
        let native_columns = connection.columns(item.id).await.map_err(message)?;
        if detail.schema != target.schema
            || detail.name != target.name
            || detail.columns.len() != native_columns.len()
            || !native.same_catalog(&connection.grid_table(item.id).await.map_err(message)?)
        {
            return Err(STALE.into());
        }
        let columns = detail
            .columns
            .iter()
            .zip(&native_columns)
            .map(|(column, meta)| {
                if i32::from(column.number) != meta.ordinal || column.name != meta.name {
                    return Err(STALE.into());
                }
                Ok(Column {
                    name: column.name.clone(),
                    native_type: column.native_type.clone(),
                    data_type: data_type(meta),
                    nullable: column.nullable,
                    writable: !column.generated && !column.identity,
                    updatable: column.updatable,
                    defaulted: column.has_default || column.identity,
                    changes_itself: column.generated,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let key = detail
            .key_columns
            .iter()
            .map(|number| {
                detail
                    .columns
                    .iter()
                    .find(|column| &column.number == number)
                    .map(|column| column.name.clone())
                    .ok_or(STALE)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let guards = connection
            .movement_guards(&native)
            .await
            .map_err(|error| guard_error(target, error))?;
        if let Some(policy) = &guards.row_filter {
            return Err(row_filter_refusal(target, policy));
        }
        let (created, modified) = native.movement_version();
        let physical_identity = digest(&(&self.topology, item.id, created))?;
        // Ordinary tables keep the revision of receipts written before these checks.
        let revision = if guards.is_plain() {
            digest(&(modified, &detail, &native_columns))?
        } else {
            digest(&(modified, &detail, &native_columns, format!("{guards:?}")))?
        };
        let write_blocker = write_blocker(&guards, detail.can_insert);
        let source_notice = source_notice(&guards, target);
        Ok(Some((
            native,
            Table {
                object: target.clone(),
                physical_identity,
                revision,
                setup_revision: None,
                columns,
                primary_key: key,
                unique_keys: Vec::new(),
                write_blocker,
                update_references: guards
                    .update_references
                    .iter()
                    .map(|reference| UpdateReference {
                        through: format!(
                            "foreign key {:?} on {}.{} (ON UPDATE {})",
                            reference.constraint, reference.schema, reference.table, reference.action
                        ),
                        columns: reference.columns.clone(),
                    })
                    .chain((!guards.unlisted_reference_columns.is_empty()).then(|| UpdateReference {
                        through: "foreign keys in tables this login may not see. Only a sysadmin or the database owner (dbo) is sure to see them all, because a DENY on a schema hides its tables from other logins".into(),
                        columns: guards.unlisted_reference_columns.clone(),
                    }))
                    .collect(),
                source_notice,
            },
        )))
    }

    async fn checked(
        &self,
        connection: &mut Session,
        expected: &Table,
    ) -> Result<GridTable, String> {
        let Some((native, observed)) = self.table(connection, &expected.object).await? else {
            return Err(STALE.into());
        };
        if &observed != expected {
            return Err(STALE.into());
        }
        Ok(native)
    }
}

fn data_type(column: &CatalogColumn) -> DataType {
    use DataType::*;
    let fractional = u8::try_from(column.scale).unwrap_or(8);
    if column.type_schema != "sys" {
        return Unsupported;
    }
    match column.native_type.as_str() {
        "bit" => Boolean,
        "tinyint" => Integer {
            bits: 8,
            signed: false,
        },
        "smallint" => Integer {
            bits: 16,
            signed: true,
        },
        "int" => Integer {
            bits: 32,
            signed: true,
        },
        "bigint" => Integer {
            bits: 64,
            signed: true,
        },
        "decimal" | "numeric" | "money" | "smallmoney" => Decimal {
            precision: u16::try_from(column.precision).ok(),
            scale: i16::try_from(column.scale).ok(),
        },
        "real" => Float { bits: 32 },
        "float" => Float {
            bits: if column.precision <= 24 { 32 } else { 64 },
        },
        "nvarchar" if column.max_length == -1 => Text { limit: None },
        "nvarchar" if column.max_length > 0 => Utf16Text {
            limit: (column.max_length / 2) as u32,
        },
        "varbinary" => Bytes {
            limit: u32::try_from(column.max_length).ok(),
        },
        "date" => Date,
        "time" => Time {
            fraction: fractional,
            zoned: false,
        },
        "datetime2" => Timestamp {
            fraction: fractional,
            zoned: false,
        },
        "datetimeoffset" => TimestampOffset {
            fraction: fractional,
        },
        "uniqueidentifier" => Uuid,
        _ => Unsupported,
    }
}

fn digest(value: &impl Serialize) -> Result<String, String> {
    let bytes =
        serde_json::to_vec(value).map_err(|_| "SQL Server movement evidence is unavailable.")?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn blob_proof(
    table: &Table,
    columns: &[String],
    row: &MovementRow,
) -> Result<serde_json::Value, String> {
    let blobs = row
        .blobs
        .iter()
        .map(|(index, blob)| (index, blob.fingerprint()))
        .collect::<BTreeMap<_, _>>();
    digest(&(
        &table.physical_identity,
        &table.revision,
        columns,
        &row.values,
        blobs,
    ))
    .map(serde_json::Value::String)
}

fn field(row: &Row, index: usize) -> Result<String, String> {
    match row.get(index) {
        Some(Value::Text(value)) if !value.is_empty() => Ok(value.clone()),
        _ => Err("SQL Server returned incomplete schema metadata.".into()),
    }
}

fn referential(row: &Row, index: usize) -> Result<DiagramReferentialAction, String> {
    use DiagramReferentialAction::*;
    let Some(Value::Int64(action)) = row.get(index) else {
        return Err("SQL Server returned an unknown referential action.".into());
    };
    match action.as_str() {
        "0" => Ok(NoAction),
        "1" => Ok(Cascade),
        "2" => Ok(SetNull),
        "3" => Ok(SetDefault),
        _ => Err("SQL Server returned an unknown referential action.".into()),
    }
}

#[async_trait::async_trait]
impl Relational for Adapter {
    fn endpoint(&self) -> &MovementEndpoint {
        &self.endpoint
    }

    async fn check_current(&self) -> Result<(), String> {
        if let Some((workspace, catalog)) = &self.catalog {
            if workspace.is_closing() {
                return Err(GONE.into());
            }
            return catalog.check();
        }
        let editors = self.state.editors().map_err(|error| error.message())?;
        let editor = tab(&editors, self.session, &self.owner).map_err(|error| error.message())?;
        if editor.identity != self.identity
            || editor
                .connection
                .try_lock()
                .is_ok_and(|connection| !connection.is_open())
        {
            return Err(GONE.into());
        }
        Ok(())
    }

    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        let (mut connection, _permit) = self.connect().await?;
        connection
            .movement_objects(after.as_ref())
            .await
            .map_err(message)
    }

    async fn inspect(&self, table: &DiagramObjectRef) -> Result<Option<Table>, String> {
        let (mut connection, _permit) = self.connect().await?;
        Ok(self
            .table(&mut connection, table)
            .await?
            .map(|(_, observed)| observed))
    }

    async fn stream(&self, table: &Table, output: mpsc::Sender<Vec<Row>>) -> Result<(), ReadError> {
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        connection
            .movement_stream_with_limits(&grid, output, PAGE_BYTES)
            .await
            .map_err(|error| match error {
                MovementReadError::Native(error) => ReadError::Other(message(error)),
                MovementReadError::Cell { column, bytes } => {
                    ReadError::Limit(ReadLimit::Cell { column, bytes })
                }
                MovementReadError::RowBytes(bytes) => ReadError::Limit(ReadLimit::RowBytes(bytes)),
                MovementReadError::ResponseBytes { bytes, .. } => {
                    ReadError::Limit(ReadLimit::FrameBytes(bytes))
                }
            })
    }

    async fn stream_rows(
        &self,
        table: &Table,
        spool: &MovementSpool,
        output: mpsc::Sender<Vec<MovementRow>>,
    ) -> Result<(), ReadError> {
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        let (sender, mut receiver) = mpsc::channel(1);
        let stream = connection.movement_stream_blobs(&grid, spool, sender);
        let forward = async {
            let mut rows = MovementRows::default();
            while let Some(row) = receiver.recv().await {
                for page in rows.push(row)? {
                    output
                        .send(page)
                        .await
                        .map_err(|_| "The transfer stopped receiving rows.".to_owned())?;
                }
            }
            if let Some(page) = rows.take() {
                output
                    .send(page)
                    .await
                    .map_err(|_| "The transfer stopped receiving rows.".to_owned())?;
            }
            Ok::<_, ReadError>(())
        };
        let (forwarded, streamed) = tokio::join!(forward, stream);
        forwarded?;
        streamed.map_err(|error| match error {
            MovementReadError::Native(error) => ReadError::Other(message(error)),
            MovementReadError::Cell { column, bytes } => {
                ReadError::Limit(ReadLimit::Cell { column, bytes })
            }
            MovementReadError::RowBytes(bytes) => ReadError::Limit(ReadLimit::RowBytes(bytes)),
            MovementReadError::ResponseBytes { bytes, .. } => {
                ReadError::Limit(ReadLimit::FrameBytes(bytes))
            }
        })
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
        if match_columns != table.primary_key {
            return Err(STALE.into());
        }
        let [row] = rows else {
            return Err(
                "SQL Server large-value writes require a single row per transaction.".into(),
            );
        };
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        let proof = blob_proof(table, columns, row)?;
        self.check_current().await?;
        let (outcome, disposition) = connection
            .movement_write_blob(&grid, columns, row, mode, spool)
            .await;
        let (outcome, proof, message) = match outcome {
            MovementCommit::Committed => (
                Commit::Committed,
                Some(proof),
                "SQL Server acknowledged the reviewed batch.".into(),
            ),
            MovementCommit::Rejected(error) => (Commit::Rejected, None, message(error)),
            MovementCommit::Unknown(error) => (Commit::Unknown, None, message(error)),
        };
        Ok(KeyedWrite {
            write: BatchWrite {
                outcome,
                proof,
                message,
            },
            dispositions: if outcome == Commit::Committed {
                vec![disposition]
            } else {
                Vec::new()
            },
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
        if match_columns != table.primary_key {
            return Err(STALE.into());
        }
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
            return Err("SQL Server large-value verification requires a single row.".into());
        };
        if proof != &blob_proof(table, columns, row)? {
            return Err(STALE.into());
        }
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        let verified = connection
            .movement_verify_blob(&grid, columns, row, equivalent_keys, spool)
            .await
            .map_err(message)?;
        self.check_current().await?;
        Ok(u64::from(verified))
    }

    async fn append(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
    ) -> Result<BatchWrite, String> {
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        let plan = GridPlan::movement(&grid, columns, rows).map_err(message)?;
        let proof = serde_json::Value::String(digest(&(
            &table.physical_identity,
            &table.revision,
            columns,
            rows,
        ))?);
        self.check_current().await?;
        let result = connection.grid_apply(&plan).await;
        let message = result.error.map_or_else(|| match result.state {
            TableApplyState::Committed => "SQL Server acknowledged the reviewed batch.".into(),
            TableApplyState::Conflict => "A row changed or a trigger altered reviewed values. SQL Server rolled back the batch.".into(),
            _ => "SQL Server did not confirm this batch.".into(),
        }, message);
        let (outcome, proof) = match result.state {
            TableApplyState::Committed => (Commit::Committed, Some(proof)),
            TableApplyState::CommitUnknown => (
                Commit::Unknown,
                result.verification.is_some().then_some(proof),
            ),
            _ => (Commit::Rejected, None),
        };
        Ok(BatchWrite {
            outcome,
            proof,
            message,
        })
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
        if matches!(
            mode,
            MovementWriteMode::Upsert | MovementWriteMode::UpdateOnly
        ) && !table.columns.iter().any(|column| column.updatable)
        {
            return Some(
                "This SQL Server table has no supported update columns under the current role."
                    .into(),
            );
        }
        mode_blocker(table.write_blocker.as_deref(), mode)
    }

    fn text_key_check_description(&self) -> Option<&'static str> {
        Some(
            "Check for duplicate mapped keys in a session-local destination table using the destination collations before writing rows.",
        )
    }

    async fn check_text_keys(
        &self,
        table: &Table,
        match_columns: &[String],
        keys: mpsc::Receiver<Vec<Row>>,
    ) -> Result<(), String> {
        if match_columns != table.primary_key {
            return Err(STALE.into());
        }
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        connection
            .movement_check_text_keys(&grid, keys)
            .await
            .map_err(|error| {
                if matches!(error.number, Some(2601 | 2627)) {
                    crate::data_movement::adapter::DUPLICATE_MATCH_KEY.into()
                } else {
                    message(error)
                }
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
        if match_columns != table.primary_key {
            return Err(
                "The selected match columns differ from this destination's native primary key."
                    .into(),
            );
        }
        if mode == MovementWriteMode::Append {
            let write = self.append(table, columns, rows).await?;
            let dispositions = if write.outcome == Commit::Committed {
                vec![RowDisposition::Inserted; rows.len()]
            } else {
                Vec::new()
            };
            return Ok(KeyedWrite {
                write,
                dispositions,
            });
        }
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        let plan = GridPlan::movement_keyed(&grid, columns, rows, mode).map_err(message)?;
        self.check_current().await?;
        let (result, dispositions) = connection.grid_apply_keyed(&plan).await;
        let (outcome, proof) = match result.state {
            TableApplyState::Committed => {
                let affected = rows
                    .iter()
                    .zip(&dispositions)
                    .filter_map(|(row, item)| (*item != RowDisposition::Skipped).then_some(row))
                    .collect::<Vec<_>>();
                let proof =
                    digest(&(&table.physical_identity, &table.revision, columns, affected))?;
                (Commit::Committed, Some(serde_json::Value::String(proof)))
            }
            TableApplyState::CommitUnknown => (Commit::Unknown, None),
            _ => (Commit::Rejected, None),
        };
        let message = result.error.map_or_else(
            || match outcome {
                Commit::Committed => "SQL Server acknowledged the reviewed batch.".into(),
                Commit::Rejected => "SQL Server rolled back the reviewed batch.".into(),
                Commit::Unknown => "SQL Server did not confirm the transaction outcome.".into(),
            },
            message,
        );
        Ok(KeyedWrite {
            write: BatchWrite {
                outcome,
                proof,
                message,
            },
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
        let expected = digest(&(&table.physical_identity, &table.revision, columns, rows))?;
        if proof.as_str() != Some(expected.as_str()) {
            return Err(
                "SQL Server movement verification evidence does not match the reviewed batch."
                    .into(),
            );
        }
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        connection
            .movement_verify(&grid, columns, rows)
            .await
            .map_err(message)
    }

    fn can_observe_destination(&self) -> bool {
        true
    }

    fn verification_authority(&self) -> Option<String> {
        let profile = self.catalog.as_ref().map(|(_, catalog)| catalog.owner);
        Some(authority_digest((
            profile,
            &self.identity.login,
            &self.identity.database_user,
        )))
    }

    async fn observe_destination(
        &self,
        table: &Table,
        evidence: &Evidence,
    ) -> Result<Counts, String> {
        if evidence.match_columns != table.primary_key {
            return Err(STALE.into());
        }
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        let mut counts = Counts::default();
        if evidence.has_blobs() {
            for (index, key) in evidence.keys.iter().enumerate() {
                let (row, blobs) = connection
                    .movement_observe_blob(
                        &grid,
                        &evidence.columns,
                        key,
                        evidence.blob_positions(index),
                    )
                    .await
                    .map_err(message)?;
                evidence.observe_blobs(&mut counts, row, &blobs);
            }
            self.check_current().await?;
            return Ok(counts);
        }
        connection
            .movement_observe(&grid, &evidence.columns, &evidence.keys, |row| {
                evidence.observe(&mut counts, row)
            })
            .await
            .map_err(message)?;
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
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        connection
            .movement_verify_skipped(&grid, columns, rows, mode)
            .await
            .map_err(message)
    }

    async fn verify_keyed(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        proof: &serde_json::Value,
    ) -> Result<u64, String> {
        let expected = digest(&(&table.physical_identity, &table.revision, columns, rows))?;
        if match_columns != table.primary_key || proof.as_str() != Some(expected.as_str()) {
            return Err(
                "SQL Server movement verification evidence does not match the reviewed batch."
                    .into(),
            );
        }
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        connection
            .movement_verify_keyed(&grid, columns, rows)
            .await
            .map_err(message)
    }

    async fn schema(&self, table: &Table) -> Result<Schema, String> {
        let (mut connection, _permit) = self.connect().await?;
        let grid = self.checked(&mut connection, table).await?;
        let capture = connection.movement_schema(&grid).await.map_err(message)?;
        let mut issues = Vec::new();
        if capture.unsupported {
            issues.push("SQL Server reported a table feature that cannot be represented exactly or withheld complete schema metadata. Schema migration requires VIEW DEFINITION on the table.".into());
        }
        let mut indexes = BTreeMap::new();
        for row in capture.indexes {
            let name = field(&row, 0)?;
            let entry = indexes.entry(name.clone()).or_insert_with(|| Index {
                name,
                columns: Vec::new(),
                unique: row.get(2) == Some(&Value::Bool(true)),
            });
            entry
                .columns
                .push((field(&row, 1)?, row.get(3) == Some(&Value::Bool(true))));
        }
        let mut foreign_keys = BTreeMap::new();
        for row in capture.foreign_keys {
            let name = field(&row, 0)?;
            if !foreign_keys.contains_key(&name) {
                foreign_keys.insert(
                    name.clone(),
                    ForeignKey {
                        name: name.clone(),
                        columns: Vec::new(),
                        target_columns: Vec::new(),
                        target: DiagramObjectRef::new(field(&row, 2)?, field(&row, 3)?),
                        on_update: referential(&row, 5)?,
                        on_delete: referential(&row, 6)?,
                        deferrable: false,
                    },
                );
            }
            let key = foreign_keys
                .get_mut(&name)
                .expect("the foreign key was recorded");
            key.columns.push(field(&row, 1)?);
            key.target_columns.push(field(&row, 4)?);
        }
        Ok(Schema {
            table: table.clone(),
            defaults: Vec::new(),
            indexes: indexes.into_values().collect(),
            foreign_keys: foreign_keys.into_values().collect(),
            issues,
        })
    }

    async fn apply_schema(&self, steps: &[MovementStep]) -> Result<BatchWrite, String> {
        let (mut connection, _permit) = self.connect().await?;
        let statements = steps
            .iter()
            .map(|step| {
                step.statement
                    .clone()
                    .ok_or("Missing reviewed SQL Server schema statement.")
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.check_current().await?;
        let (outcome, message) = match connection.movement_apply_schema(&statements).await {
            MovementCommit::Committed => (
                Commit::Committed,
                "SQL Server acknowledged the reviewed schema transaction.".into(),
            ),
            MovementCommit::Rejected(error) => (Commit::Rejected, error.to_string()),
            MovementCommit::Unknown(error) => (
                Commit::Unknown,
                format!("SQL Server did not confirm the schema transaction outcome. {error}"),
            ),
        };
        Ok(BatchWrite {
            outcome,
            proof: None,
            message,
        })
    }

    fn can_apply_schema(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod endpoint_tests {
    use super::launcher_endpoint;

    /// A launcher editor kept for its export after a reload is not offered to the new
    /// page; the same editor otherwise is, and another window's or a saved one is not.
    #[test]
    fn a_kept_launcher_editor_is_not_an_endpoint() {
        assert!(launcher_endpoint(true, false, false));
        assert!(!launcher_endpoint(true, false, true));
        assert!(!launcher_endpoint(false, false, false));
        assert!(!launcher_endpoint(true, true, false));
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    fn plain() -> MovementGuards {
        MovementGuards {
            triggers_visible: true,
            policies_visible: true,
            ..MovementGuards::default()
        }
    }

    #[test]
    fn triggers_and_hidden_triggers_block_every_write_mode() {
        use MovementWriteMode::*;
        let triggers = MovementGuards {
            triggers: true,
            ..plain()
        };
        let hidden = MovementGuards {
            triggers_visible: false,
            ..plain()
        };
        for (guards, expected) in [(triggers, TRIGGERS), (hidden, HIDDEN_TRIGGERS)] {
            for can_insert in [true, false] {
                let blocker = write_blocker(&guards, can_insert);
                for mode in [Append, InsertMissing, Upsert, UpdateOnly] {
                    assert_eq!(
                        mode_blocker(blocker.as_deref(), mode).as_deref(),
                        Some(expected)
                    );
                }
            }
        }
        // Missing insert permission blocks only modes that insert.
        let blocker = write_blocker(&plain(), false);
        assert_eq!(mode_blocker(blocker.as_deref(), UpdateOnly), None);
        assert_eq!(
            mode_blocker(blocker.as_deref(), Upsert).as_deref(),
            Some(INSERT_BLOCKER)
        );
        assert_eq!(write_blocker(&plain(), true), None);
    }

    /// A login that a DENY keeps from the table's definition sees no index, so
    /// `unlisted_reference_columns` comes back empty: it is incomplete, not
    /// "no foreign key". Such a login also cannot see the triggers, and that
    /// alone must refuse every write mode, Update only without insert rights
    /// included, and keep the guards from counting as plain.
    #[test]
    fn a_login_denied_the_table_definition_cannot_write_whatever_its_unique_keys_show() {
        use MovementWriteMode::*;
        let denied = MovementGuards {
            update_references: Vec::new(),
            unlisted_reference_columns: Vec::new(),
            triggers: false,
            triggers_visible: false,
            row_filter: None,
            policies_visible: false,
        };
        // A new write mode fails to compile here until it is added to the list.
        let every = |mode: MovementWriteMode| match mode {
            Append | InsertMissing | Upsert | UpdateOnly => mode,
        };
        for can_insert in [true, false] {
            let blocker = write_blocker(&denied, can_insert);
            assert_eq!(blocker.as_deref(), Some(HIDDEN_TRIGGERS));
            for mode in [Append, InsertMissing, Upsert, UpdateOnly].map(every) {
                assert_eq!(
                    mode_blocker(blocker.as_deref(), mode).as_deref(),
                    Some(HIDDEN_TRIGGERS),
                    "{mode:?}, can insert {can_insert}"
                );
            }
        }
        assert!(!denied.is_plain());
    }

    #[test]
    fn hidden_security_policies_are_stated_and_filters_refused() {
        let target = DiagramObjectRef::new("sales", "orders");
        assert_eq!(source_notice(&plain(), &target), None);
        let hidden = MovementGuards {
            policies_visible: false,
            ..plain()
        };
        assert!(
            source_notice(&hidden, &target)
                .unwrap()
                .contains("row-level security hides rows of sales.orders")
        );
        assert!(row_filter_refusal(&target, "[rls].[tenants]").starts_with(
            "The SQL Server security policy [rls].[tenants] filters rows of sales.orders"
        ));
    }
}
