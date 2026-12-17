use super::{
    CHANGED, Counts, DataType, Evidence, KeyedWrite, NativeTable, PAGE_BYTES, PostgresMovement,
    ReadError, ReadLimit, Relational, Row, RowDisposition, Session, Table, Value, bound_query,
    command, commit, describe, query, query_bounded, quote, read_error, reject_batch,
    transferred_values_equal,
};
use crate::workbench::movement_rows::MovementRows;
use datastratum_core::{
    MOVEMENT_BLOB_CHUNK_BYTES, MOVEMENT_BLOB_INLINE_BYTES, MOVEMENT_BLOB_MAX_BYTES,
    MOVEMENT_BLOB_ROW_BYTES, MovementBlobHasher, MovementBlobKind, MovementRow, MovementSpool,
    MovementWriteMode,
};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

const SOURCE_FETCH: usize = 16;
const SPOOL_ERROR: &str = "The private PostgreSQL transfer value could not be read or staged.";

pub(super) async fn fetch_headers(session: &mut Session) -> Result<Vec<Row>, String> {
    let sql = format!("FETCH FORWARD {SOURCE_FETCH} FROM ds_movement_source");
    // The driver keeps its existing 1 MiB page limit. A bounded cursor fetch can
    // contain one full driver page per row before the next slice lookup.
    query_bounded(session, &sql, &[], SOURCE_FETCH, SOURCE_FETCH * PAGE_BYTES).await
}

fn blob_kind(data_type: &DataType) -> Option<MovementBlobKind> {
    match data_type {
        DataType::Text { .. } => Some(MovementBlobKind::Text),
        DataType::Bytes { .. } => Some(MovementBlobKind::Bytes),
        _ => None,
    }
}

fn data_bytes(name: &str, kind: MovementBlobKind) -> String {
    match kind {
        MovementBlobKind::Bytes => name.into(),
        MovementBlobKind::Text => format!("pg_catalog.convert_to({name}::pg_catalog.text, 'UTF8')"),
    }
}

struct Projection {
    names: Vec<String>,
    kinds: Vec<Option<MovementBlobKind>>,
}

impl Projection {
    fn new(table: &Table, columns: &[String]) -> Result<Self, String> {
        let names = columns.iter().map(|name| quote(name)).collect();
        let kinds = columns
            .iter()
            .map(|name| {
                table
                    .columns
                    .iter()
                    .find(|column| &column.name == name)
                    .map(|column| blob_kind(&column.data_type))
                    .ok_or(CHANGED.to_owned())
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { names, kinds })
    }

    fn header(&self) -> String {
        let mut fields = Vec::new();
        let mut lengths = Vec::new();
        for (name, kind) in self.names.iter().zip(&self.kinds) {
            if let Some(kind) = kind {
                let size = format!("pg_catalog.octet_length({})", data_bytes(name, *kind));
                fields.push(format!(
                    "CASE WHEN {size} <= {MOVEMENT_BLOB_INLINE_BYTES} THEN {name} END"
                ));
                lengths.push(size);
            } else {
                fields.push(name.clone());
                lengths.push("NULL::pg_catalog.int4".into());
            }
        }
        let measurements = lengths.join(", ");
        fields.push(format!("ARRAY[{measurements}]::pg_catalog.text"));
        fields.join(", ")
    }

    fn slice(
        &self,
        index: usize,
        from: &str,
        predicate: &str,
        offset: u64,
    ) -> Result<String, String> {
        let kind = self.kinds[index].ok_or(CHANGED)?;
        let value = data_bytes(&self.names[index], kind);
        Ok(format!(
            "SELECT pg_catalog.substr({value}, {}, {MOVEMENT_BLOB_CHUNK_BYTES}) FROM ONLY {from} WHERE {predicate} LIMIT 2",
            offset + 1,
        ))
    }
}

fn lengths(value: &Value, width: usize) -> Result<Vec<Option<u64>>, String> {
    let Value::Text(value) = value else {
        return Err(CHANGED.into());
    };
    let values = value
        .strip_prefix('{')
        .and_then(|value| value.strip_suffix('}'))
        .ok_or(CHANGED)?;
    let result = values
        .split(',')
        .map(|value| match value {
            "NULL" => Ok(None),
            _ => value
                .parse::<u64>()
                .map(Some)
                .map_err(|_| CHANGED.to_owned()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if result.len() != width {
        return Err(CHANGED.into());
    }
    Ok(result)
}

async fn bytes(
    session: &mut Session,
    sql: &str,
    keys: &[Value],
    expected: usize,
) -> Result<Vec<u8>, String> {
    let mut rows = bound_query(session, sql, keys, 2).await?;
    if rows.len() == 1
        && let Some(mut row) = rows.pop()
        && row.len() == 1
        && let Some(Value::Bytes(data)) = row.pop()
        && data.len() == expected
    {
        return Ok(data);
    }
    Err(CHANGED.into())
}

impl PostgresMovement {
    pub(super) async fn stream_blobs(
        &self,
        table: &Table,
        spool: &MovementSpool,
        output: mpsc::Sender<Vec<MovementRow>>,
    ) -> Result<(), ReadError> {
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        let admitted = self.admitted(session, table, true).await?;
        let columns = table
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect::<Vec<_>>();
        let projection = Projection::new(table, &columns)?;
        // A TID belongs to the pinned repeatable-read snapshot and provides a
        // bounded row handle even when the source lacks a primary key.
        if !admitted.privileges.select || projection.kinds.iter().all(Option::is_none) {
            drop(connection);
            let (sender, mut receiver) = mpsc::channel::<Vec<Row>>(1);
            let forward = async {
                while let Some(page) = receiver.recv().await {
                    output
                        .send(page.into_iter().map(MovementRow::from).collect())
                        .await
                        .map_err(|_| {
                            ReadError::Other("The transfer stopped receiving rows.".into())
                        })?;
                }
                Ok(())
            };
            let (sent, native) = tokio::join!(forward, self.stream(table, sender));
            return sent.and(native);
        }
        let from = admitted.qualified_name();
        let order = if table.primary_key.is_empty() {
            String::new()
        } else {
            format!(
                " ORDER BY {}",
                table
                    .primary_key
                    .iter()
                    .map(|name| quote(name))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        command(session, &format!(
            "DECLARE ds_movement_source NO SCROLL CURSOR FOR SELECT {}, ctid::pg_catalog.text FROM ONLY {from}{order}",
            projection.header()
        )).await.map_err(|error| read_error(&admitted, error))?;
        let mut pages = MovementRows::default();
        loop {
            let headers = fetch_headers(session).await?;
            let done = headers.len() < SOURCE_FETCH;
            for mut header in headers {
                let tid = header.pop().ok_or(CHANGED.to_owned())?;
                let lengths = lengths(&header.pop().ok_or(CHANGED.to_owned())?, columns.len())?;
                if lengths.iter().flatten().sum::<u64>() > MOVEMENT_BLOB_ROW_BYTES as u64 {
                    return Err(ReadError::Limit(ReadLimit::RowBytes(
                        MOVEMENT_BLOB_ROW_BYTES,
                    )));
                }
                let mut row = MovementRow::from(header);
                for (index, length) in lengths.into_iter().enumerate() {
                    if let Some(length) =
                        length.filter(|length| *length > MOVEMENT_BLOB_INLINE_BYTES as u64)
                    {
                        if length > MOVEMENT_BLOB_MAX_BYTES as u64 {
                            return Err(ReadError::Limit(ReadLimit::Cell {
                                column: columns[index].clone(),
                                bytes: MOVEMENT_BLOB_MAX_BYTES,
                            }));
                        }
                        let kind = projection.kinds[index].ok_or(CHANGED.to_owned())?;
                        let mut writer = spool.start(kind, length).map_err(spool_error)?;
                        let mut offset = 0;
                        while offset < length {
                            let sql = projection.slice(
                                index,
                                &from,
                                "ctid OPERATOR(pg_catalog.=) $1::pg_catalog.tid",
                                offset,
                            )?;
                            let count =
                                (length - offset).min(MOVEMENT_BLOB_CHUNK_BYTES as u64) as usize;
                            let chunk =
                                bytes(session, &sql, std::slice::from_ref(&tid), count).await?;
                            writer.push(&chunk).map_err(spool_error)?;
                            offset += chunk.len() as u64;
                        }
                        row.blobs
                            .insert(index, writer.finish().map_err(spool_error)?);
                    }
                }
                for page in pages.push(row)? {
                    output
                        .send(page)
                        .await
                        .map_err(|_| "The transfer stopped receiving rows.".to_owned())?;
                }
            }
            if done {
                break;
            }
            self.check_current().await?;
        }
        if let Some(page) = pages.take() {
            output
                .send(page)
                .await
                .map_err(|_| "The transfer stopped receiving rows.".to_owned())?;
        }
        Ok(self.check_current().await?)
    }

    pub(super) async fn write_blob(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        mode: MovementWriteMode,
        spool: &MovementSpool,
    ) -> Result<KeyedWrite, String> {
        let [row] = rows else {
            return Err(
                "PostgreSQL large-value writes require a single row per transaction.".into(),
            );
        };
        if match_columns != table.primary_key {
            return Err(CHANGED.into());
        }
        let projection = Projection::new(table, columns)?;
        let (where_key, keys) = lookup(table, columns, row)?;
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        let native = self.admitted_in_mode(session, table, false, mode).await?;
        let staged = async {
            use MovementWriteMode::{Append, InsertMissing, UpdateOnly, Upsert};
            use RowDisposition::{Inserted, Skipped, Updated};
            let path = native.qualified_name();
            self.check_current().await?;
            if mode == InsertMissing && !bound_query(
                session, &format!("SELECT 1 FROM ONLY {path} WHERE {where_key} LIMIT 1"), &keys, 1,
            ).await?.is_empty() {
                return Ok((Skipped, None));
            }
            for (index, name) in columns.iter().enumerate() {
                let column = table.columns.iter().find(|column| column.name == *name).ok_or(CHANGED)?;
                if columns[..index].contains(name)
                    || mode != UpdateOnly && !column.writable
                    || matches!(mode, Upsert | UpdateOnly) && !match_columns.contains(name) && !column.updatable
                {
                    return Err(CHANGED.into());
                }
            }
            if mode == UpdateOnly && !bound_query(
                session, &format!("SELECT 1 FROM ONLY {path} WHERE {where_key} LIMIT 1"), &keys, 1,
            ).await?.iter().any(|row| !row.is_empty()) {
                return Ok((Skipped, None));
            }
            let xid = query(session, "SELECT pg_catalog.pg_current_xact_id()::pg_catalog.text", &[], 1).await?;
            let xid = match xid.as_slice() {
                [row] => match row.as_slice() {
                    [Value::Text(text)] => text.parse::<u64>().map_err(|_| CHANGED)? as u32,
                    _ => return Err(CHANGED.into()),
                },
                _ => return Err(CHANGED.into()),
            }.to_string();
            command(session, "CREATE TEMP TABLE ds_movement_chunks (field int4, position int8, body bytea) ON COMMIT DROP")
                .await.map_err(|error| error.to_string())?;
            let mut staged = Vec::with_capacity(columns.len());
            for i in 0..columns.len() {
                if let Some(blob) = row.blobs.get(&i) {
                    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
                    let mut offset = 0;
                    let sql = format!("INSERT INTO pg_temp.ds_movement_chunks VALUES ({i}, $1, $2)");
                    while offset < blob.length {
                        let count = spool.read(blob, offset, &mut buffer).map_err(spool_error)?;
                        if count == 0 {
                            return Err(SPOOL_ERROR.into());
                        }
                        query(session, &sql, &[&(offset as i64), &&buffer[..count]], 0).await?;
                        offset += count as u64;
                    }
                    let expression = format!("(SELECT pg_catalog.string_agg(body, ''::pg_catalog.bytea ORDER BY position) FROM pg_temp.ds_movement_chunks WHERE field={i})");
                    staged.push(Some(if blob.kind == MovementBlobKind::Text {
                        format!("pg_catalog.convert_from({expression}, 'UTF8')")
                    } else {
                        expression
                    }));
                } else {
                    staged.push(None);
                }
            }

            let mut insert_bindings = Vec::new();
            let insert_values = staged.iter().zip(&row.values).map(|(expression, value)| {
                expression.clone().unwrap_or_else(|| {
                    insert_bindings.push(value.clone());
                    format!("${}", insert_bindings.len())
                })
            }).collect::<Vec<_>>();
            let mut update_bindings = keys.clone();
            let assignments = columns.iter().enumerate().filter(|(_, name)| !match_columns.contains(name))
                .map(|(i, _)| {
                    let expression = staged[i].clone().unwrap_or_else(|| {
                        update_bindings.push(row.values[i].clone());
                        format!("${}", update_bindings.len())
                    });
                    format!("{} = {expression}", projection.names[i])
                }).collect::<Vec<_>>();
            let update = format!("UPDATE ONLY {path} SET {} WHERE {where_key} RETURNING 1", assignments.join(", "));
            let conflict = if mode == Append || mode == UpdateOnly {
                String::new()
            } else {
                format!(" ON CONFLICT ON CONSTRAINT {} DO NOTHING", conflict_name(session, &native).await?)
            };
            let insert = format!("INSERT INTO {path} ({}) VALUES ({}){conflict} RETURNING 1", projection.names.join(", "), insert_values.join(", "));
            let mut disposition = Skipped;
            if matches!(mode, Upsert | UpdateOnly) && !assignments.is_empty()
                && !bound_query(session, &update, &update_bindings, 1).await?.is_empty()
            {
                disposition = Updated;
            }
            if disposition == Skipped && mode != UpdateOnly {
                if !bound_query(session, &insert, &insert_bindings, 1).await?.is_empty() {
                    disposition = Inserted;
                } else if mode == Upsert && !assignments.is_empty() {
                    if bound_query(session, &update, &update_bindings, 1).await?.is_empty() {
                        return Err(CHANGED.into());
                    }
                    disposition = Updated;
                }
            }
            if disposition != Skipped
                && !matches_row(session, &projection, &path, &where_key, &keys, row, &xid, spool).await?
            {
                return Err("PostgreSQL changed a reviewed value during insertion or update.".into());
            }
            if describe(session, &native).await? != *table {
                return Err(CHANGED.into());
            }
            self.check_current().await?;
            Ok((disposition, Some(serde_json::Value::String(xid))))
        }.await;
        match staged {
            Ok((disposition, proof)) => {
                self.check_current().await?;
                Ok(KeyedWrite {
                    write: commit(session, proof).await,
                    dispositions: vec![disposition],
                })
            }
            Err(reason) => reject_batch(session, reason).await.map(|write| KeyedWrite {
                write,
                dispositions: Vec::new(),
            }),
        }
    }

    pub(super) async fn observe_blob_rows(
        &self,
        session: &mut Session,
        table: &Table,
        native: &NativeTable,
        evidence: &Evidence,
    ) -> Result<Counts, String> {
        let projection = Projection::new(table, &evidence.columns)?;
        let path = native.qualified_name();
        let predicate = table
            .primary_key
            .iter()
            .enumerate()
            .map(|(i, name)| format!("{} OPERATOR(pg_catalog.=) ${}", quote(name), i + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!(
            "SELECT {} FROM ONLY {path} WHERE {predicate} LIMIT 2",
            projection.header(),
        );
        let mut counts = Counts::default();
        for (index, key) in evidence.keys.iter().enumerate() {
            let mut matches = bound_query(session, &sql, key, 2).await?;
            if matches.len() > 1 {
                return Err(CHANGED.into());
            }
            let Some(mut row) = matches.pop() else {
                evidence.observe(&mut counts, None);
                continue;
            };
            let measures = lengths(&row.pop().ok_or(CHANGED)?, evidence.columns.len())?;
            let mut fingerprints = BTreeMap::new();
            let mut used = 0;
            for (i, length) in measures.into_iter().enumerate() {
                let Some(length) =
                    length.filter(|length| *length > MOVEMENT_BLOB_INLINE_BYTES as u64)
                else {
                    continue;
                };
                used += length;
                row[i] = Value::NativeBinary(Vec::new());
                if !evidence.blob_positions(index).contains(&i)
                    || length > MOVEMENT_BLOB_MAX_BYTES as u64
                    || used > MOVEMENT_BLOB_ROW_BYTES as u64
                {
                    continue;
                }
                let kind = projection.kinds[i].ok_or(CHANGED)?;
                let mut hasher = MovementBlobHasher::new(kind, length);
                let mut offset = 0;
                while offset < length {
                    let sql = projection.slice(i, &path, &predicate, offset)?;
                    let count = (length - offset).min(MOVEMENT_BLOB_CHUNK_BYTES as u64) as usize;
                    let chunk = bytes(session, &sql, key, count).await?;
                    hasher.push(&chunk).map_err(spool_error)?;
                    offset += count as u64;
                }
                row[i] = Value::Null;
                fingerprints.insert(i, hasher.finish().map_err(spool_error)?);
            }
            evidence.observe_blobs(&mut counts, Some(row), &fingerprints);
        }
        self.check_current().await?;
        Ok(counts)
    }

    pub(super) async fn verify_blob(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[MovementRow],
        proof: &serde_json::Value,
        spool: &MovementSpool,
    ) -> Result<u64, String> {
        let [row] = rows else {
            return Err("PostgreSQL large-value verification requires a single row.".into());
        };
        let xid = proof
            .as_str()
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or(CHANGED)?
            .to_string();
        let projection = Projection::new(table, columns)?;
        let (predicate, keys) = lookup(table, columns, row)?;
        let mut connection = self.fresh().await?;
        let session = &mut connection.session;
        let native = self.admitted(session, table, true).await?;
        let result = matches_row(
            session,
            &projection,
            &native.qualified_name(),
            &predicate,
            &keys,
            row,
            &xid,
            spool,
        )
        .await?;
        self.check_current().await?;
        Ok(u64::from(result))
    }
}

fn spool_error(_: std::io::Error) -> String {
    SPOOL_ERROR.into()
}

fn lookup(table: &Table, columns: &[String], row: &MovementRow) -> Result<(String, Row), String> {
    if table.primary_key.is_empty()
        || columns.len() != row.values.len()
        || row.blobs.iter().any(|(&i, blob)| {
            row.values.get(i) != Some(&Value::Null)
                || blob.length == 0
                || blob.length > MOVEMENT_BLOB_MAX_BYTES as u64
        })
    {
        return Err(CHANGED.into());
    }
    let mut keys = Vec::new();
    let mut predicate = Vec::new();
    for (i, key) in table.primary_key.iter().enumerate() {
        let pos = columns
            .iter()
            .position(|column| column == key)
            .ok_or(CHANGED)?;
        let value = &row.values[pos];
        if value == &Value::Null {
            return Err(CHANGED.into());
        }
        keys.push(value.clone());
        predicate.push(format!("{} OPERATOR(pg_catalog.=) ${}", quote(key), i + 1));
    }
    Ok((predicate.join(" AND "), keys))
}

async fn conflict_name(session: &mut Session, table: &NativeTable) -> Result<String, String> {
    let key = table
        .key
        .as_ref()
        .filter(|key| key.primary)
        .ok_or(CHANGED)?;
    let constraints = query(
        session,
        "SELECT conname::pg_catalog.text FROM pg_catalog.pg_constraint WHERE conrelid=$1 AND conindid=$2 AND contype='p' AND convalidated AND NOT condeferrable",
        &[&table.oid, &key.index_oid],
        1,
    ).await?;
    match constraints.as_slice() {
        [row] => match row.as_slice() {
            [Value::Text(name)] => Ok(quote(name)),
            _ => Err(CHANGED.into()),
        },
        _ => Err(CHANGED.into()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn matches_row(
    session: &mut Session,
    projection: &Projection,
    path: &str,
    predicate: &str,
    keys: &[Value],
    expected: &MovementRow,
    xid: &str,
    spool: &MovementSpool,
) -> Result<bool, String> {
    let sql = format!(
        "SELECT {}, xmin::pg_catalog.text FROM ONLY {path} WHERE {predicate} LIMIT 2",
        projection.header()
    );
    let mut rows = bound_query(session, &sql, keys, 2).await?;
    if rows.len() != 1 {
        return Ok(false);
    }
    let mut actual = rows.pop().ok_or(CHANGED)?;
    if actual.pop() != Some(Value::Text(xid.into())) {
        return Ok(false);
    }
    let lengths = lengths(&actual.pop().ok_or(CHANGED)?, expected.values.len())?;
    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
    for (i, expected_value) in expected.values.iter().enumerate() {
        if let Some(blob) = expected.blobs.get(&i) {
            if lengths[i] != Some(blob.length) || projection.kinds[i] != Some(blob.kind) {
                return Ok(false);
            }
            let mut offset = 0;
            while offset < blob.length {
                let count = spool.read(blob, offset, &mut buffer).map_err(spool_error)?;
                if count == 0 {
                    return Err(SPOOL_ERROR.into());
                }
                let sql = projection.slice(i, path, predicate, offset)?;
                if bytes(session, &sql, keys, count).await? != buffer[..count] {
                    return Ok(false);
                }
                offset += count as u64;
            }
        } else if lengths[i].is_some_and(|length| length > MOVEMENT_BLOB_INLINE_BYTES as u64)
            || !transferred_values_equal(&actual[i], expected_value)
        {
            return Ok(false);
        }
    }
    Ok(true)
}
