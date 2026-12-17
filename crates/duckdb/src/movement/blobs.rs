use super::{
    Engine, Kind, Outcome, Relation, Result, Session, StreamError, Write, equal, identifier,
    native_column, offsets_stated,
    preview::{self, Format},
};
use datastratum_core::{
    MOVEMENT_BLOB_CHUNK_BYTES, MOVEMENT_BLOB_INLINE_BYTES, MOVEMENT_BLOB_MAX_BYTES,
    MOVEMENT_BLOB_ROW_BYTES, MovementBlobDigest, MovementBlobHasher, MovementBlobKind, MovementRow,
    MovementRowDisposition, MovementSpool, MovementWriteMode, Row, Value,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobBatch {
    pub relation: Relation,
    pub columns: Vec<String>,
    pub row: MovementRow,
}

pub type BlobObservation = (Option<Row>, BTreeMap<usize, MovementBlobDigest>);

impl Session {
    pub fn movement_blob_stream<E: From<StreamError>>(
        &self,
        relation: &Relation,
        spool: &MovementSpool,
        mut send: impl FnMut(MovementRow) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.status().map_err(StreamError::Native)?;
        let mut failure = None;
        let result = self.engine.read_for(Duration::from_secs(600), || {
            self.check_relation(relation)?;
            let from = self.movement_from(&relation.object)?;
            let columns = relation
                .columns
                .iter()
                .map(native_column)
                .collect::<Vec<_>>();
            let (projection, formats, binary) = projection(&columns)?;
            let mut sql = format!("SELECT {projection} FROM {from}");
            if !relation.primary_key.is_empty() {
                let key = relation
                    .primary_key
                    .iter()
                    .map(|name| identifier(name))
                    .collect::<Vec<_>>();
                sql.push_str(&format!(" ORDER BY {}", key.join(", ")));
            }
            self.engine
                .stream_movement_bytes(&sql, &[], &binary, |values| {
                    if values
                        .iter()
                        .flatten()
                        .map(|value| value.len())
                        .sum::<usize>()
                        > MOVEMENT_BLOB_ROW_BYTES
                    {
                        failure = Some(StreamError::RowBytes(MOVEMENT_BLOB_ROW_BYTES).into());
                        return Err(Kind::Limit.into());
                    }
                    let mut row = MovementRow::from(Vec::with_capacity(values.len()));
                    for (i, (format, value)) in formats.iter().copied().zip(values).enumerate() {
                        match (blob_kind(format), value) {
                            (Some(kind), Some(bytes))
                                if bytes.len() > MOVEMENT_BLOB_INLINE_BYTES =>
                            {
                                if bytes.len() > MOVEMENT_BLOB_MAX_BYTES {
                                    failure = Some(
                                        StreamError::Cell {
                                            column: columns[i].name.clone(),
                                            bytes: MOVEMENT_BLOB_MAX_BYTES,
                                        }
                                        .into(),
                                    );
                                    return Err(Kind::Limit.into());
                                }
                                let mut writer =
                                    spool.start(kind, bytes.len() as u64).map_err(spool_error)?;
                                for chunk in bytes.chunks(MOVEMENT_BLOB_CHUNK_BYTES) {
                                    writer.push(chunk).map_err(spool_error)?;
                                }
                                row.blobs.insert(i, writer.finish().map_err(spool_error)?);
                                row.values.push(Value::Null);
                            }
                            (_, value) => row.values.push(inline(format, value)?),
                        }
                    }
                    send(row).map_err(|error| {
                        failure = Some(error);
                        Kind::Unavailable.into()
                    })
                })
        });
        self.status().map_err(StreamError::Native)?;
        result.map_err(|error| failure.unwrap_or_else(|| StreamError::Native(error).into()))
    }

    pub fn movement_write_blob(
        &self,
        batch: &BlobBatch,
        mode: MovementWriteMode,
        spool: &MovementSpool,
    ) -> Result<(Outcome, MovementRowDisposition)> {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{Append, InsertMissing, UpdateOnly};

        if mode != Append && !batch.relation.supports_text_match() {
            return Err(Kind::Invalid.into());
        }
        let statement = checked(batch)?;
        let keys = statement.key(&batch.row.values);
        let mut disposition = Skipped;
        let outcome = self.movement_write(|| {
            self.check_relation(&batch.relation)?;
            let from = self.movement_from(&batch.relation.object)?;
            let exists = mode != Append
                && Write::exists(&self.engine, &statement.exists_lookup(&from), &keys)?;
            if matches!((mode, exists), (InsertMissing, true) | (UpdateOnly, false)) {
                return Ok(());
            }
            self.engine.execute(
                "CREATE TEMP TABLE ds_movement_chunks (field INTEGER, position BIGINT, body VARCHAR)"
            )?;
            let mut expressions = Vec::new();
            let mut bindings = Vec::new();
            for (index, (column, value)) in statement.columns.iter().zip(&batch.row.values).enumerate() {
                if exists && statement.keys.contains(&index) {
                    continue;
                }
                let expression = if let Some(blob) = batch.row.blobs.get(&index) {
                    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
                    let mut offset = 0;
                    let sql = format!(
                        "INSERT INTO temp.main.ds_movement_chunks VALUES ({index}, CAST(? AS BIGINT), system.main.hex(CAST(? AS BLOB)))"
                    );
                    while offset < blob.length {
                        let count = spool.read(blob, offset, &mut buffer).map_err(spool_error)?;
                        if count == 0 || count as u64 > blob.length - offset {
                            return Err(Kind::Invalid.into());
                        }
                        let values = [Value::UInt64(offset.to_string()), Value::Bytes(buffer[..count].to_vec())];
                        if self.engine.changed(&sql, &values)? != 1 {
                            return Err(Kind::Unavailable.into());
                        }
                        offset += count as u64;
                    }
                    let value = format!(
                        "(SELECT system.main.unhex(system.main.string_agg(body, '' ORDER BY position)) FROM temp.main.ds_movement_chunks WHERE field={index})"
                    );
                    if blob.kind == MovementBlobKind::Text {
                        format!("system.main.decode({value})")
                    } else {
                        value
                    }
                } else {
                    bindings.push(value.clone());
                    "?".into()
                };
                let cast = format!("CAST({expression} AS {})", column.native_type);
                expressions.push(if exists {
                    format!("{} = {cast}", identifier(&column.name))
                } else {
                    cast
                });
            }
            let sql = if exists {
                if expressions.is_empty() {
                    return Ok(());
                }
                bindings.extend(keys.iter().cloned());
                disposition = Updated;
                format!("UPDATE {from} SET {} WHERE {}", expressions.join(", "), statement.predicate)
            } else {
                disposition = Inserted;
                format!("INSERT INTO {from} ({}) VALUES ({})", statement.names, expressions.join(", "))
            };
            if self.engine.changed(&sql, &bindings)? != 1
                || !matches_row(&self.engine, &from, &statement, batch, spool)?
            {
                return Err(Kind::Invalid.into());
            }
            self.engine.execute("DROP TABLE temp.main.ds_movement_chunks")
        })?;
        Ok((outcome, disposition))
    }

    pub fn movement_verify_blob(&self, batch: &BlobBatch, spool: &MovementSpool) -> Result<bool> {
        self.status()?;
        let statement = checked(batch)?;
        let verified = self.engine.read_for(Duration::from_secs(8), || {
            self.check_relation(&batch.relation)?;
            let from = self.movement_from(&batch.relation.object)?;
            matches_row(&self.engine, &from, &statement, batch, spool)
        });
        self.status()?;
        verified
    }

    pub fn movement_observe_blob(
        &self,
        relation: &Relation,
        columns: &[String],
        key: &Row,
        positions: &[usize],
    ) -> Result<BlobObservation> {
        self.status()?;
        let statement = Write::bind(relation, columns)?;
        if key.len() != statement.keys.len() || key.contains(&Value::Null) {
            return Err(Kind::Invalid.into());
        }
        let result = self.engine.read_for(Duration::from_secs(8), || {
            self.check_relation(relation)?;
            let from = self.movement_from(&relation.object)?;
            let (projection, formats, binary) = projection(&statement.columns)?;
            let sql = format!(
                "SELECT {projection} FROM {from} WHERE {} LIMIT 2",
                statement.predicate
            );
            let mut fingerprints = BTreeMap::new();
            let mut observed = None;
            self.engine
                .stream_movement_bytes(&sql, key, &binary, |values| {
                    if observed.is_some() {
                        return Err(Kind::Stale.into());
                    }
                    let mut used = 0;
                    let row = formats
                        .iter()
                        .copied()
                        .zip(values)
                        .enumerate()
                        .map(|(i, (format, bytes))| {
                            if let (Some(kind), Some(bytes)) = (blob_kind(format), bytes)
                                && bytes.len() > MOVEMENT_BLOB_INLINE_BYTES
                            {
                                used += bytes.len();
                                if !positions.contains(&i)
                                    || bytes.len() > MOVEMENT_BLOB_MAX_BYTES
                                    || used > MOVEMENT_BLOB_ROW_BYTES
                                {
                                    return Ok(Value::NativeBinary(Vec::new()));
                                }
                                let mut hasher = MovementBlobHasher::new(kind, bytes.len() as u64);
                                for chunk in bytes.chunks(MOVEMENT_BLOB_CHUNK_BYTES) {
                                    hasher.push(chunk).map_err(spool_error)?;
                                }
                                fingerprints.insert(i, hasher.finish().map_err(spool_error)?);
                                Ok(Value::Null)
                            } else {
                                inline(format, bytes)
                            }
                        })
                        .collect::<Result<Row>>()?;
                    observed = Some(row);
                    Ok(())
                })?;
            Ok((observed, fingerprints))
        });
        self.status()?;
        result
    }
}

fn spool_error(_: std::io::Error) -> super::super::Error {
    Kind::Unavailable.into()
}

fn checked(batch: &BlobBatch) -> Result<Write> {
    let statement = Write::bind(&batch.relation, &batch.columns)?;
    if batch.row.values.len() != batch.columns.len()
        || !offsets_stated(&statement.columns, &batch.row.values)
        || statement
            .keys
            .iter()
            .any(|&i| batch.row.values[i] == Value::Null)
        || batch.row.blobs.iter().any(|(&i, blob)| {
            batch.row.values.get(i) != Some(&Value::Null)
                || blob.length == 0
                || blob.length > MOVEMENT_BLOB_MAX_BYTES as u64
                || statement
                    .columns
                    .get(i)
                    .and_then(|column| Format::movement(&column.native_type).ok())
                    .and_then(blob_kind)
                    != Some(blob.kind)
        })
    {
        return Err(Kind::Invalid.into());
    }
    Ok(statement)
}

fn projection(columns: &[super::super::Column]) -> Result<(String, Vec<Format>, Vec<bool>)> {
    let formats = columns
        .iter()
        .map(|column| Format::movement(&column.native_type))
        .collect::<Result<Vec<_>>>()?;
    let binary = formats
        .iter()
        .map(|format| matches!(format, Format::Blob))
        .collect::<Vec<_>>();
    let sql = columns
        .iter()
        .zip(&formats)
        .map(|(column, format)| {
            let name = identifier(&column.name);
            match format {
                Format::Blob => name,
                Format::Instant => preview::utc_text(&name),
                _ => format!("CAST({name} AS VARCHAR)"),
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    Ok((sql, formats, binary))
}

fn inline(format: Format, bytes: Option<&[u8]>) -> Result<Value> {
    let Some(bytes) = bytes else {
        return Ok(Value::Null);
    };
    if bytes.len() > super::PAGE_BYTES {
        return Err(Kind::Limit.into());
    }
    if matches!(format, Format::Blob) {
        return Ok(Value::Bytes(bytes.to_vec()));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Kind::Invalid)?;
    format.value(Some(text.into()))
}

fn blob_kind(format: Format) -> Option<MovementBlobKind> {
    match format {
        Format::Text => Some(MovementBlobKind::Text),
        Format::Blob => Some(MovementBlobKind::Bytes),
        _ => None,
    }
}

fn matches_row(
    engine: &Engine,
    from: &str,
    statement: &Write,
    batch: &BlobBatch,
    spool: &MovementSpool,
) -> Result<bool> {
    let (projection, formats, binary) = projection(&statement.columns)?;
    let sql = format!(
        "SELECT {projection} FROM {from} WHERE {} LIMIT 2",
        statement.predicate
    );
    let keys = statement.key(&batch.row.values);
    let mut seen = false;
    let mut matching = false;
    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
    engine.stream_movement_bytes(&sql, &keys, &binary, |values| {
        if seen {
            return Err(Kind::Stale.into());
        }
        seen = true;
        for (index, (format, actual)) in formats.iter().copied().zip(values).enumerate() {
            if let Some(blob) = batch.row.blobs.get(&index) {
                let Some(actual) = actual.filter(|bytes| bytes.len() as u64 == blob.length) else {
                    return Ok(());
                };
                let mut offset = 0;
                for bytes in actual.chunks(MOVEMENT_BLOB_CHUNK_BYTES) {
                    let count = spool
                        .read(blob, offset, &mut buffer[..bytes.len()])
                        .map_err(spool_error)?;
                    if count != bytes.len() {
                        return Err(Kind::Invalid.into());
                    }
                    if bytes != &buffer[..count] {
                        return Ok(());
                    }
                    offset += count as u64;
                }
            } else if !equal(&inline(format, actual)?, &batch.row.values[index]) {
                return Ok(());
            }
        }
        matching = true;
        Ok(())
    })?;
    Ok(matching)
}
