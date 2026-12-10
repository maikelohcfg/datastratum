use super::{
    Error, GridPosition, GridTable, Kind, MovementCommit, MovementReadError, MovementWriteMode,
    READ_TIMEOUT, RESPONSE_LIMIT, Row, Session, Statement, TableQuery, Value, control,
    mapped_columns, matches_cells, meta, select_rows, timeout,
};
use crate::grid::{
    GRID_COLUMN_LIMIT, RowBudget,
    edit::key_condition,
    page_statement_with_projection,
    value::{Binding, Parameter},
};
use crate::{Tds, net::Budget, observe};
use datastratum_core::{
    MOVEMENT_BLOB_CHUNK_BYTES, MOVEMENT_BLOB_INLINE_BYTES, MOVEMENT_BLOB_MAX_BYTES,
    MOVEMENT_BLOB_ROW_BYTES, MovementBlobDigest, MovementBlobHasher, MovementBlobKind, MovementRow,
    MovementRowDisposition, MovementSpool, TableReviewParameter,
};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

const UTF8_COLLATION: &str = "Latin1_General_100_BIN2_UTF8";

struct Projection {
    index: Vec<usize>,
    kinds: Vec<Option<MovementBlobKind>>,
    fields: Vec<String>,
}

impl Projection {
    fn new(table: &GridTable, index: Vec<usize>) -> Self {
        let kinds = index
            .iter()
            .map(|&i| match table.columns[i].ty.as_str() {
                "char" | "varchar" | "nchar" | "nvarchar" => Some(MovementBlobKind::Text),
                "binary" | "varbinary" => Some(MovementBlobKind::Bytes),
                _ => None,
            })
            .collect();
        let fields = index
            .iter()
            .map(|&i| meta::quote(&table.columns[i].name))
            .collect();
        Self {
            index,
            kinds,
            fields,
        }
    }

    fn bytes(&self, position: usize) -> Result<String, Error> {
        let name = &self.fields[position];
        match self.kinds[position] {
            Some(MovementBlobKind::Bytes) => Ok(format!("CONVERT(varbinary(max),{name})")),
            Some(MovementBlobKind::Text) => Ok(format!(
                "CONVERT(varbinary(max),CONVERT(varchar(max),CONVERT(nvarchar(max),{name}) COLLATE {UTF8_COLLATION}))"
            )),
            None => Err(Error::new(Kind::Invalid)),
        }
    }

    fn header(&self, table: &GridTable) -> Result<String, Error> {
        let mut fields = Vec::new();
        let mut lengths = Vec::new();
        for (position, &i) in self.index.iter().enumerate() {
            let name = &self.fields[position];
            let scalar = match table.columns[i].ty.as_str() {
                "money" => format!("CONVERT(decimal(19,4),{name})"),
                "smallmoney" => format!("CONVERT(decimal(10,4),{name})"),
                "timestamp" => format!("CONVERT(binary(8),{name})"),
                _ => name.clone(),
            };
            if let Some(kind) = self.kinds[position] {
                let size = format!("DATALENGTH({})", self.bytes(position)?);
                fields.push(format!(
                    "CASE WHEN {size} <= {MOVEMENT_BLOB_INLINE_BYTES} THEN {scalar} END"
                ));
                let size_string = format!("COALESCE(CONVERT(varchar(20),{size}),'-')");
                if kind == MovementBlobKind::Text {
                    let native = format!("CONVERT(nvarchar(max),{name})");
                    let roundtrip = format!(
                        "CONVERT(nvarchar(max), CONVERT(varchar(max),{native} COLLATE {UTF8_COLLATION}))"
                    );
                    lengths.push(format!(
                        "CASE WHEN {size} > {MOVEMENT_BLOB_INLINE_BYTES} AND CONVERT(varbinary(max),{roundtrip}) <> CONVERT(varbinary(max),{native}) THEN 'invalid' ELSE {size_string} END"
                    ));
                } else {
                    lengths.push(size_string);
                }
            } else {
                fields.push(scalar);
                lengths.push("'-'".into());
            }
        }
        fields.push(lengths.join(" + ',' + "));
        Ok(fields.join(", "))
    }

    fn decode_header(&self, row: &mut Row) -> Result<Vec<Option<u64>>, Error> {
        let Some(Value::Text(sizes)) = row.pop() else {
            return Err(Error::new(Kind::UnsupportedType));
        };
        let lengths = sizes
            .split(',')
            .map(|len| {
                if len == "-" {
                    Ok(None)
                } else {
                    len.parse::<u64>()
                        .map(Some)
                        .map_err(|_| Error::new(Kind::UnsupportedType))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        if lengths.len() != self.index.len() || row.len() != self.index.len() {
            return Err(Error::new(Kind::Connection));
        }
        Ok(lengths)
    }
}

async fn select_slice(
    client: &mut Tds,
    budget: &Budget,
    table: &GridTable,
    key: &Row,
    value: &str,
    offset: u64,
    wanted: usize,
) -> Result<Vec<u8>, Error> {
    let mut statement = Statement::new("");
    let predicate = key_condition(table, &mut statement, key)?;
    statement.finalize(format!(
        "SELECT TOP (2) SUBSTRING({value}, {}, {wanted}) FROM {} WHERE {predicate}",
        offset + 1,
        table.address()
    ));
    let result = select_rows(client, budget, &statement, 2).await?;
    let mut rows = result.rows;
    if !result.limited
        && rows.len() == 1
        && let Some(mut row) = rows.pop()
        && row.len() == 1
        && let Some(Value::Bytes(data)) = row.pop()
        && data.len() == wanted
    {
        return Ok(data);
    }
    Err(Error::new(Kind::TargetChanged))
}

async fn pin(
    client: &mut Tds,
    budget: &Budget,
    table: &GridTable,
    write: bool,
) -> Result<(), Error> {
    control(client, budget, "SET LOCK_TIMEOUT 5000; SET NOCOUNT ON; SET XACT_ABORT OFF; SET TRANSACTION ISOLATION LEVEL SERIALIZABLE; BEGIN TRANSACTION;").await?;
    let hint = if write {
        "HOLDLOCK"
    } else {
        "TABLOCK,HOLDLOCK"
    };
    let pin = Statement::new(format!(
        "SELECT TOP (1) CONVERT(int,1) FROM {} WITH ({hint})",
        table.address()
    ));
    select_rows(client, budget, &pin, 1).await?;
    if &meta::inspect(client, budget, table.object_id).await? != table {
        return Err(Error::new(Kind::TargetChanged));
    }
    Ok(())
}

async fn rollback(client: &mut Tds, budget: &Budget) -> Result<(), Error> {
    timeout(
        READ_TIMEOUT,
        control(client, budget, "IF @@TRANCOUNT>0 ROLLBACK TRANSACTION;"),
    )
    .await
    .map_err(|_| Error::new(Kind::TimedOut))?
}

fn unavailable(_: std::io::Error) -> Error {
    Error::new(Kind::Limit)
}

impl Session {
    pub async fn movement_stream_blobs(
        &mut self,
        table: &GridTable,
        spool: &MovementSpool,
        output: mpsc::Sender<MovementRow>,
    ) -> Result<(), MovementReadError> {
        if table.key.is_empty() {
            return Err(Error::new(Kind::Invalid).into());
        }
        let projection = Projection::new(table, (0..table.columns.len()).collect());
        let header = projection.header(table)?;
        let mut client = self.grid_client()?;
        let result = async {
            timeout(READ_TIMEOUT, pin(&mut client, &self.budget, table, false))
                .await
                .map_err(|_| Error::new(Kind::TimedOut))??;
            let query = TableQuery {
                limit: 100,
                ..TableQuery::default()
            };
            let mut cursor = None;
            loop {
                let position = cursor.clone().map(GridPosition::Key);
                let (statement, order, offset) =
                    page_statement_with_projection(table, &query, position.as_ref(), &header)?;
                if offset.is_some() {
                    return Err(Error::new(Kind::TargetChanged).into());
                }
                let result = timeout(
                    READ_TIMEOUT,
                    super::super::select_projected_rows(
                        &mut client,
                        &self.budget,
                        &statement,
                        usize::from(query.limit),
                        GRID_COLUMN_LIMIT + 1,
                        RowBudget::Decoded,
                    ),
                )
                .await
                .map_err(|_| Error::new(Kind::TimedOut))?
                .map_err(|error| {
                    if self.budget.exceeded() {
                        MovementReadError::ResponseBytes {
                            bytes: RESPONSE_LIMIT,
                            cause: error,
                        }
                    } else {
                        MovementReadError::Native(error)
                    }
                })?;
                if result.rows.is_empty() && result.limited {
                    return Err(MovementReadError::RowBytes(super::super::BYTE_LIMIT));
                }
                let next = result.limited.then(|| {
                    let last = result.rows.last().expect("a limited page has a cursor");
                    order
                        .iter()
                        .map(|sort| last[sort.index].clone())
                        .collect::<Row>()
                });
                for mut row in result.rows {
                    let lengths = projection.decode_header(&mut row)?;
                    if lengths.iter().flatten().sum::<u64>() > MOVEMENT_BLOB_ROW_BYTES as u64 {
                        return Err(MovementReadError::RowBytes(MOVEMENT_BLOB_ROW_BYTES));
                    }
                    let key = table.key.iter().map(|&i| row[i].clone()).collect::<Row>();
                    if key.contains(&Value::Null) {
                        return Err(Error::new(Kind::Invalid).into());
                    }
                    let mut movement = MovementRow::from(row);
                    for (i, length) in lengths.into_iter().enumerate() {
                        if let Some(length) =
                            length.filter(|length| *length > MOVEMENT_BLOB_INLINE_BYTES as u64)
                        {
                            if length > MOVEMENT_BLOB_MAX_BYTES as u64 {
                                return Err(MovementReadError::Cell {
                                    column: table.columns[i].name.clone(),
                                    bytes: MOVEMENT_BLOB_MAX_BYTES,
                                });
                            }
                            let kind = projection.kinds[i]
                                .ok_or_else(|| Error::new(Kind::UnsupportedType))?;
                            let value = projection.bytes(i)?;
                            let mut writer = spool.start(kind, length).map_err(unavailable)?;
                            let mut offset = 0;
                            while offset < length {
                                let count = (length - offset).min(MOVEMENT_BLOB_CHUNK_BYTES as u64)
                                    as usize;
                                let chunk = timeout(
                                    READ_TIMEOUT,
                                    select_slice(
                                        &mut client,
                                        &self.budget,
                                        table,
                                        &key,
                                        &value,
                                        offset,
                                        count,
                                    ),
                                )
                                .await
                                .map_err(|_| Error::new(Kind::TimedOut))??;
                                writer.push(&chunk).map_err(unavailable)?;
                                offset += chunk.len() as u64;
                            }
                            movement
                                .blobs
                                .insert(i, writer.finish().map_err(unavailable)?);
                        }
                    }
                    output
                        .send(movement)
                        .await
                        .map_err(|_| Error::new(Kind::Cancelled))?;
                }
                if next.is_none() {
                    break;
                }
                if cursor == next {
                    return Err(Error::new(Kind::TargetChanged).into());
                }
                cursor = next;
            }
            Ok(())
        }
        .await;
        let rolled_back = rollback(&mut client, &self.budget).await;
        if rolled_back.is_ok() && result.is_ok() {
            self.client = Some(client);
        }
        result.and(rolled_back.map_err(Into::into))
    }

    pub async fn movement_write_blob(
        &mut self,
        table: &GridTable,
        columns: &[String],
        row: &MovementRow,
        mode: MovementWriteMode,
        spool: &MovementSpool,
    ) -> (MovementCommit, MovementRowDisposition) {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{Append, InsertMissing, UpdateOnly};
        let (projection, key) = match planned_row(table, columns, row) {
            Ok(plan) => plan,
            Err(error) => return (MovementCommit::Rejected(error), Skipped),
        };
        let mut client = match self.grid_client() {
            Ok(client) => client,
            Err(error) => return (MovementCommit::Rejected(error), Skipped),
        };
        let mut writing = false;
        let mut committing = false;
        let work = timeout(READ_TIMEOUT, async {
            pin(&mut client, &self.budget, table, true).await?;
            if mode != UpdateOnly && !table.can_insert
                || matches!(mode, UpdateOnly | MovementWriteMode::Upsert) && !table.can_update
            {
                return Err(Error::new(Kind::Invalid));
            }
            let exists = if mode == Append {
                false
            } else {
                let mut lookup = Statement::new("");
                let key = key_condition(table, &mut lookup, &key)?;
                lookup.finalize(format!(
                    "SELECT TOP (1) CONVERT(int,1) FROM {} WITH (UPDLOCK,HOLDLOCK) WHERE {key}",
                    table.address()
                ));
                !select_rows(&mut client, &self.budget, &lookup, 1)
                    .await?
                    .rows
                    .is_empty()
            };
            let mut disposition = Skipped;
            if !matches!((mode, exists), (InsertMissing, true) | (UpdateOnly, false)) {
                let staged = stage(&mut client, &self.budget, &projection, row, spool).await?;
                let mut statement = Statement::new("");
                let mut expressions = Vec::new();
                for (i, &index) in projection.index.iter().enumerate() {
                    if exists && table.key.contains(&index) {
                        continue;
                    }
                    let column = &table.columns[index];
                    if !column.writable() {
                        return Err(Error::new(Kind::Invalid));
                    }
                    let value = if let Some(value) = &staged[i] {
                        let declaration = column
                            .declaration()
                            .ok_or_else(|| Error::new(Kind::Invalid))?;
                        let value = if let Some(collation) = &column.collation {
                            format!("{value} COLLATE {collation}")
                        } else {
                            value.clone()
                        };
                        format!("CONVERT({declaration},{value})")
                    } else {
                        statement.typed(column, &row.values[i], false)?
                    };
                    expressions.push(if exists {
                        format!("{} = {value}", projection.fields[i])
                    } else {
                        value
                    });
                }
                let address = table.address();
                if !expressions.is_empty() {
                    let sql = if exists {
                        let key = key_condition(table, &mut statement, &key)?;
                        disposition = Updated;
                        format!(
                            "UPDATE {address} SET {} WHERE {key}",
                            expressions.join(", ")
                        )
                    } else {
                        disposition = Inserted;
                        format!(
                            "INSERT INTO {address} ({}) VALUES ({})",
                            projection.fields.join(", "),
                            expressions.join(", ")
                        )
                    };
                    statement.finalize(format!("{sql}; SELECT CONVERT(int,@@ROWCOUNT);"));
                    writing = true;
                    let result = select_rows(&mut client, &self.budget, &statement, 1).await?;
                    if result.limited || result.rows.as_slice() != [vec![Value::Int64("1".into())]]
                    {
                        return Err(Error::new(Kind::TargetChanged));
                    }
                    self.budget.reset(crate::PROBE_LIMIT);
                    let (identity, transaction) = observe(&mut client).await?;
                    if identity != self.identity || transaction.depth != 1 || transaction.state != 1
                    {
                        return Err(Error::new(Kind::OutcomeUnknown));
                    }
                    if !matches_row(
                        &mut client,
                        &self.budget,
                        table,
                        &projection,
                        &key,
                        row,
                        exists,
                        spool,
                    )
                    .await?
                        || &meta::inspect(&mut client, &self.budget, table.object_id).await?
                            != table
                    {
                        return Err(Error::new(Kind::TargetChanged));
                    }
                }
                control(&mut client, &self.budget, "DROP TABLE #ds_movement_chunks;").await?;
            }
            committing = true;
            control(&mut client, &self.budget, "COMMIT TRANSACTION;").await?;
            Ok(disposition)
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        match work {
            Ok(disposition) => {
                self.client = Some(client);
                (MovementCommit::Committed, disposition)
            }
            Err(mut error) => {
                let confirmed = !committing
                    && timeout(READ_TIMEOUT, async {
                        self.budget.reset(crate::PROBE_LIMIT);
                        let (identity, state) = observe(&mut client).await?;
                        if identity != self.identity || state.depth <= 0 {
                            return Err(Error::new(Kind::OutcomeUnknown));
                        }
                        control(&mut client, &self.budget, "ROLLBACK TRANSACTION;").await
                    })
                    .await
                    .is_ok_and(|result| result.is_ok());
                let uncertain = writing
                    && (!confirmed
                        || error.kind == Kind::OutcomeUnknown
                        || matches!(error.number, Some(266 | 3609)));
                error.connection_retired = true;
                error.may_have_effects = uncertain;
                let outcome = if uncertain {
                    MovementCommit::Unknown(error)
                } else {
                    MovementCommit::Rejected(error)
                };
                (outcome, Skipped)
            }
        }
    }

    pub async fn movement_verify_blob(
        &mut self,
        table: &GridTable,
        columns: &[String],
        row: &MovementRow,
        equivalent_keys: bool,
        spool: &MovementSpool,
    ) -> Result<bool, Error> {
        let (projection, key) = planned_row(table, columns, row)?;
        let mut client = self.grid_client()?;
        let state = timeout(READ_TIMEOUT, async {
            pin(&mut client, &self.budget, table, false).await?;
            matches_row(
                &mut client,
                &self.budget,
                table,
                &projection,
                &key,
                row,
                equivalent_keys,
                spool,
            )
            .await
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        rollback(&mut client, &self.budget).await?;
        self.settled_read(client, state).await
    }

    pub async fn movement_observe_blob(
        &mut self,
        table: &GridTable,
        columns: &[String],
        key: &Row,
        positions: &[usize],
    ) -> Result<(Option<Row>, BTreeMap<usize, MovementBlobDigest>), Error> {
        let projection = Projection::new(table, mapped_columns(table, columns)?);
        let mut client = self.grid_client()?;
        let state = timeout(READ_TIMEOUT, async {
            pin(&mut client, &self.budget, table, false).await?;
            let mut fingerprints = BTreeMap::new();
            let Some((mut row, lengths)) =
                observe_header(&mut client, &self.budget, table, &projection, key).await?
            else {
                return Ok((None, fingerprints));
            };
            let mut used = 0;
            for (i, length) in lengths.into_iter().enumerate() {
                let Some(length) =
                    length.filter(|length| *length > MOVEMENT_BLOB_INLINE_BYTES as u64)
                else {
                    continue;
                };
                row[i] = Value::NativeBinary(Vec::new());
                used += length;
                if !positions.contains(&i)
                    || length > MOVEMENT_BLOB_MAX_BYTES as u64
                    || used > MOVEMENT_BLOB_ROW_BYTES as u64
                {
                    continue;
                }
                let kind = projection.kinds[i].ok_or_else(|| Error::new(Kind::UnsupportedType))?;
                let mut hasher = MovementBlobHasher::new(kind, length);
                let value = projection.bytes(i)?;
                let mut offset = 0;
                while offset < length {
                    let count = (length - offset).min(MOVEMENT_BLOB_CHUNK_BYTES as u64) as usize;
                    let data =
                        select_slice(&mut client, &self.budget, table, key, &value, offset, count)
                            .await?;
                    hasher.push(&data).map_err(unavailable)?;
                    offset += count as u64;
                }
                row[i] = Value::Null;
                fingerprints.insert(i, hasher.finish().map_err(unavailable)?);
            }
            Ok((Some(row), fingerprints))
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        rollback(&mut client, &self.budget).await?;
        self.settled_read(client, state).await
    }
}

fn planned_row(
    table: &GridTable,
    columns: &[String],
    row: &MovementRow,
) -> Result<(Projection, Row), Error> {
    let indexes = mapped_columns(table, columns)?;
    let projection = Projection::new(table, indexes);
    if table.key.is_empty()
        || projection.index.len() != row.values.len()
        || row.blobs.iter().any(|(&i, blob)| {
            row.values.get(i) != Some(&Value::Null)
                || blob.length == 0
                || blob.length > MOVEMENT_BLOB_MAX_BYTES as u64
                || projection.kinds.get(i).copied().flatten() != Some(blob.kind)
        })
    {
        return Err(Error::new(Kind::Invalid));
    }
    let keys = table
        .key
        .iter()
        .map(|index| {
            let position = projection
                .index
                .iter()
                .position(|candidate| candidate == index)
                .ok_or_else(|| Error::new(Kind::Invalid))?;
            let value = row.values[position].clone();
            if value == Value::Null {
                Err(Error::new(Kind::Invalid))
            } else {
                Ok(value)
            }
        })
        .collect::<Result<_, _>>()?;
    Ok((projection, keys))
}

async fn stage(
    client: &mut Tds,
    budget: &Budget,
    projection: &Projection,
    row: &MovementRow,
    spool: &MovementSpool,
) -> Result<Vec<Option<String>>, Error> {
    control(
        client,
        budget,
        "CREATE TABLE #ds_movement_chunks (field int, position bigint, body varchar(max));",
    )
    .await?;
    let mut fields = vec![None; projection.index.len()];
    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
    for (&i, blob) in &row.blobs {
        let mut offset = 0;
        while offset < blob.length {
            let count = spool.read(blob, offset, &mut buffer).map_err(unavailable)?;
            if count == 0 {
                return Err(Error::new(Kind::Invalid));
            }
            let (binding, consumed) = match blob.kind {
                MovementBlobKind::Bytes => (Binding::Bytes(buffer[..count].to_vec()), count),
                MovementBlobKind::Text => {
                    let data = &buffer[..count];
                    let text = match std::str::from_utf8(data) {
                        Ok(text) => text,
                        Err(error) if error.error_len().is_none() && error.valid_up_to() > 0 => {
                            std::str::from_utf8(&data[..error.valid_up_to()])
                                .map_err(|_| Error::new(Kind::Invalid))?
                        }
                        Err(_) => return Err(Error::new(Kind::Invalid)),
                    };
                    (Binding::Text(Some(text.into())), text.len())
                }
            };
            let mut statement = Statement::new(format!(
                "INSERT INTO #ds_movement_chunks VALUES ({i}, {offset}, CONVERT(varchar(max),CONVERT(varbinary(max),@P1),2)); SELECT CONVERT(int,@@ROWCOUNT);"
            ));
            statement.bindings.push(Parameter {
                value: binding,
                detail: TableReviewParameter {
                    label: String::new(),
                    native_type: String::new(),
                    value: None,
                },
            });
            let result = select_rows(client, budget, &statement, 1).await?;
            if result.limited || result.rows.as_slice() != [vec![Value::Int64("1".into())]] {
                return Err(Error::new(Kind::Connection));
            }
            offset += consumed as u64;
        }
        let value = format!(
            "(SELECT CONVERT(varbinary(max), STRING_AGG(body,'') WITHIN GROUP (ORDER BY position),2) FROM #ds_movement_chunks WHERE field={i})"
        );
        fields[i] = Some(if blob.kind == MovementBlobKind::Text {
            format!("CONVERT(nvarchar(max),{value})")
        } else {
            value
        });
    }
    Ok(fields)
}

#[allow(clippy::too_many_arguments)]
async fn matches_row(
    client: &mut Tds,
    budget: &Budget,
    table: &GridTable,
    projection: &Projection,
    key: &Row,
    row: &MovementRow,
    equivalent_keys: bool,
    spool: &MovementSpool,
) -> Result<bool, Error> {
    let Some((actual, lengths)) = observe_header(client, budget, table, projection, key).await?
    else {
        return Ok(false);
    };
    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
    for (i, expected) in row.values.iter().enumerate() {
        if let Some(blob) = row.blobs.get(&i) {
            if lengths[i] != Some(blob.length) {
                return Ok(false);
            }
            let value = projection.bytes(i)?;
            let mut offset = 0;
            while offset < blob.length {
                let count = spool.read(blob, offset, &mut buffer).map_err(unavailable)?;
                if count == 0 {
                    return Err(Error::new(Kind::Invalid));
                }
                if select_slice(client, budget, table, key, &value, offset, count).await?
                    != buffer[..count]
                {
                    return Ok(false);
                }
                offset += count as u64;
            }
        } else if lengths[i].is_some_and(|length| length > MOVEMENT_BLOB_INLINE_BYTES as u64)
            || !(equivalent_keys
                && table.key.contains(&projection.index[i])
                && matches!(expected, Value::Text(_))
                || matches_cells(&actual, &[(i, expected.clone())]))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn observe_header(
    client: &mut Tds,
    budget: &Budget,
    table: &GridTable,
    projection: &Projection,
    key: &Row,
) -> Result<Option<(Row, Vec<Option<u64>>)>, Error> {
    let mut statement = Statement::new("");
    let predicate = key_condition(table, &mut statement, key)?;
    statement.finalize(format!(
        "SELECT TOP (2) {} FROM {} WHERE {predicate}",
        projection.header(table)?,
        table.address()
    ));
    let result = super::super::select_projected_rows(
        client,
        budget,
        &statement,
        2,
        GRID_COLUMN_LIMIT + 1,
        RowBudget::Decoded,
    )
    .await?;
    let mut rows = result.rows;
    if result.limited || rows.len() > 1 {
        return Err(Error::new(Kind::Limit));
    }
    rows.pop()
        .map(|mut row| {
            let lengths = projection.decode_header(&mut row)?;
            Ok((row, lengths))
        })
        .transpose()
}
