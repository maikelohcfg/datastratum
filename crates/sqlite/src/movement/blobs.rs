//! Blob staging and comparison on the same scoped native snapshots as ordinary movement.
use super::{
    CHANGED, Connection, Limit, Movement, Outcome, Relation, Result, StreamError, ValueRef, bind,
    bind_key, decode_value, error, mapped_keys, names, params_from_iter, predicate, quote,
    same_value,
};
use datastratum_core::{
    MOVEMENT_BLOB_CHUNK_BYTES, MOVEMENT_BLOB_INLINE_BYTES, MOVEMENT_BLOB_MAX_BYTES, MovementBlob,
    MovementBlobDigest, MovementBlobHasher, MovementBlobKind, MovementRow, MovementRowDisposition,
    MovementSpool, MovementWriteMode, Row, Value,
};
use std::collections::BTreeMap;

const NATIVE_ROW_BYTES: usize = 2 * MOVEMENT_BLOB_MAX_BYTES + super::ROW_BYTES;
const SPOOL_ERROR: &str = "The private SQLite transfer value could not be read or staged.";

pub(super) fn set_native_limit(db: &Connection) -> Result<()> {
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, NATIVE_ROW_BYTES as i32)
        .map_err(error)?;
    Ok(())
}

impl Movement {
    pub fn observe_blob_rows(
        &self,
        relation: &Relation,
        match_columns: &[String],
        columns: &[String],
        keys: &[Row],
        positions: &[Vec<usize>],
        mut observe: impl FnMut(Option<Row>, &BTreeMap<usize, MovementBlobDigest>),
    ) -> Result<()> {
        if positions.len() != keys.len() {
            return Err(CHANGED.into());
        }
        let mut position = 0;
        self.observe_raw(relation, match_columns, columns, keys, true, |row| {
            let expected = &positions[position];
            position += 1;
            let mut fingerprints = BTreeMap::new();
            let values = row
                .map(|row| {
                    (0..columns.len())
                        .map(|index| {
                            let raw = row.get_ref(index).map_err(error)?;
                            let (kind, bytes) = match raw {
                                ValueRef::Blob(bytes) => (MovementBlobKind::Bytes, bytes),
                                ValueRef::Text(bytes) => (MovementBlobKind::Text, bytes),
                                _ => return Ok(decode_value(raw)),
                            };
                            if expected.contains(&index) && bytes.len() <= MOVEMENT_BLOB_MAX_BYTES {
                                let mut hasher = MovementBlobHasher::new(kind, bytes.len() as u64);
                                for chunk in bytes.chunks(MOVEMENT_BLOB_CHUNK_BYTES) {
                                    hasher.push(chunk).map_err(spool_error)?;
                                }
                                fingerprints.insert(index, hasher.finish().map_err(spool_error)?);
                                Ok(Value::Null)
                            } else if bytes.len() > MOVEMENT_BLOB_INLINE_BYTES {
                                // NativeBinary is a non-match for a reviewed writable SQLite value.
                                Ok(Value::NativeBinary(Vec::new()))
                            } else {
                                Ok(decode_value(raw))
                            }
                        })
                        .collect::<Result<Row>>()
                })
                .transpose()?;
            observe(values, &fingerprints);
            Ok(())
        })
    }

    pub fn stream_rows<E: From<StreamError> + From<String>>(
        &self,
        relation: &Relation,
        spool: &MovementSpool,
        mut send: impl FnMut(MovementRow) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.source_rows(relation, true, |row| {
            let mut movement = MovementRow {
                values: Vec::with_capacity(relation.columns.len()),
                blobs: Default::default(),
            };
            for (index, column) in relation.columns.iter().enumerate() {
                let raw = row.get_ref(index).map_err(error)?;
                let payload = match raw {
                    ValueRef::Blob(bytes) => Some((MovementBlobKind::Bytes, bytes)),
                    ValueRef::Text(bytes) => Some((MovementBlobKind::Text, bytes)),
                    _ => None,
                };
                if let Some((kind, bytes)) = payload
                    && bytes.len() > MOVEMENT_BLOB_INLINE_BYTES
                {
                    // SQLite materializes its native row. Borrow its payload and only
                    // copy bounded slices across the native/Rust boundary.
                    if bytes.len() > MOVEMENT_BLOB_MAX_BYTES {
                        return Err(StreamError::Cell {
                            column: column.name.clone(),
                            bytes: MOVEMENT_BLOB_MAX_BYTES,
                        }
                        .into());
                    }
                    let mut writer = spool.start(kind, bytes.len() as u64).map_err(spool_error)?;
                    for chunk in bytes.chunks(MOVEMENT_BLOB_CHUNK_BYTES) {
                        writer.push(chunk).map_err(spool_error)?;
                    }
                    movement
                        .blobs
                        .insert(index, writer.finish().map_err(spool_error)?);
                    movement.values.push(Value::Null);
                } else {
                    movement.values.push(decode_value(raw));
                }
            }
            send(movement)
        })
    }

    pub fn write_blob_row(
        &self,
        relation: &Relation,
        match_columns: &[String],
        columns: &[String],
        row: &MovementRow,
        mode: MovementWriteMode,
        spool: &MovementSpool,
    ) -> Result<(Outcome, MovementRowDisposition)> {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{Append, InsertMissing, UpdateOnly, Upsert};

        let keys = blob_keys(relation, match_columns, columns, row)?;
        let destination = format!("main.{}", quote(&relation.object.name));
        let predicate = predicate(relation, match_columns, columns, &keys);
        let lookup = format!("SELECT 1 FROM {destination} WHERE {predicate} LIMIT 1");
        let mut disposition = Skipped;
        let outcome = self.write(|db| {
            self.require(db, relation)?;
            if let Some(reason) = &relation.write_blocker {
                return Err(reason.clone());
            }
            if let Some(reason) = relation.update_blocker(mode, match_columns, columns) {
                return Err(reason);
            }
            set_native_limit(db)?;
            let key = bind_key(&row.values, &keys)?;
            let exists = mode != Append
                && db
                    .prepare(&lookup)
                    .map_err(error)?
                    .exists(params_from_iter(&key))
                    .map_err(error)?;
            if matches!((mode, exists), (InsertMissing, true) | (UpdateOnly, false)) {
                return Ok(());
            }

            db.execute_batch(
                "CREATE TEMP TABLE ds_movement_blob (id INTEGER PRIMARY KEY, body BLOB NOT NULL)",
            )
            .map_err(error)?;
            let mut expressions = Vec::with_capacity(columns.len());
            let mut bindings = Vec::new();
            for (index, value) in row.values.iter().enumerate() {
                if exists && keys.contains(&index) {
                    continue;
                }
                let expression = match row.blobs.get(&index) {
                    Some(blob) => {
                        stage(db, index, blob, spool)?;
                        let body =
                            format!("(SELECT body FROM temp.ds_movement_blob WHERE id={index})");
                        if blob.kind == MovementBlobKind::Text {
                            format!("CAST({body} AS TEXT)")
                        } else {
                            body
                        }
                    }
                    None => {
                        bindings.push(bind(value)?);
                        "?".into()
                    }
                };
                expressions.push(if exists {
                    format!("{} = {expression}", quote(&columns[index]))
                } else {
                    expression
                });
            }

            let sql = if exists && matches!(mode, UpdateOnly | Upsert) {
                if expressions.is_empty() {
                    return Ok(());
                }
                bindings.extend(key);
                disposition = Updated;
                format!(
                    "UPDATE OR ABORT {destination} SET {} WHERE {predicate}",
                    expressions.join(", ")
                )
            } else {
                disposition = Inserted;
                format!(
                    "INSERT OR ABORT INTO {destination} ({}) VALUES ({})",
                    names(columns),
                    expressions.join(", ")
                )
            };
            if db
                .execute(&sql, params_from_iter(bindings))
                .map_err(error)?
                != 1
            {
                return Err("SQLite did not confirm the expected change to one row.".into());
            }
            if !matches_row(
                db,
                relation,
                columns,
                row,
                &keys,
                &predicate,
                disposition == Updated,
                spool,
            )? {
                return Err(
                    "SQLite changed at least one value during binding or insertion.".into(),
                );
            }
            Ok(())
        })?;
        Ok((outcome, disposition))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn verify_blob_row(
        &self,
        relation: &Relation,
        match_columns: &[String],
        columns: &[String],
        row: &MovementRow,
        equivalent_keys: bool,
        spool: &MovementSpool,
    ) -> Result<bool> {
        let keys = blob_keys(relation, match_columns, columns, row)?;
        let predicate = predicate(relation, match_columns, columns, &keys);
        self.snapshot(|db| {
            self.require(db, relation)?;
            set_native_limit(db)?;
            matches_row(
                db,
                relation,
                columns,
                row,
                &keys,
                &predicate,
                equivalent_keys,
                spool,
            )
        })
    }
}

fn spool_error(_: std::io::Error) -> String {
    SPOOL_ERROR.into()
}

fn blob_keys(
    relation: &Relation,
    match_columns: &[String],
    columns: &[String],
    row: &MovementRow,
) -> Result<Vec<usize>> {
    let keys = mapped_keys(
        relation,
        match_columns,
        columns,
        std::slice::from_ref(&row.values),
    )?;
    if row.blobs.iter().any(|(index, blob)| {
        keys.contains(index)
            || row.values.get(*index) != Some(&Value::Null)
            || blob.length == 0
            || blob.length > MOVEMENT_BLOB_MAX_BYTES as u64
    }) {
        return Err(CHANGED.into());
    }
    Ok(keys)
}

fn stage(db: &Connection, index: usize, blob: &MovementBlob, spool: &MovementSpool) -> Result<()> {
    db.execute(
        "INSERT INTO temp.ds_movement_blob VALUES (?1, zeroblob(?2))",
        (index as i64, blob.length as i64),
    )
    .map_err(error)?;
    let mut target = db
        .blob_open("temp", "ds_movement_blob", "body", index as i64, false)
        .map_err(error)?;
    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
    let mut offset = 0;
    while offset < blob.length {
        let count = spool.read(blob, offset, &mut buffer).map_err(spool_error)?;
        if count == 0 || count as u64 > blob.length - offset {
            return Err(SPOOL_ERROR.into());
        }
        target
            .write_at(&buffer[..count], offset as usize)
            .map_err(error)?;
        offset += count as u64;
    }
    target.close().map_err(error)
}

#[allow(clippy::too_many_arguments)]
fn matches_row(
    db: &Connection,
    relation: &Relation,
    columns: &[String],
    expected: &MovementRow,
    keys: &[usize],
    predicate: &str,
    equivalent_keys: bool,
    spool: &MovementSpool,
) -> Result<bool> {
    let sql = format!(
        "SELECT {} FROM main.{} WHERE {predicate} LIMIT 2",
        names(columns),
        quote(&relation.object.name)
    );
    let mut statement = db.prepare(&sql).map_err(error)?;
    let key = bind_key(&expected.values, keys)?;
    let mut rows = statement.query(params_from_iter(key)).map_err(error)?;
    let Some(row) = rows.next().map_err(error)? else {
        return Ok(false);
    };
    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
    for (index, value) in expected.values.iter().enumerate() {
        let native = row.get_ref(index).map_err(error)?;
        let matches = if let Some(blob) = expected.blobs.get(&index) {
            let actual = match (blob.kind, native) {
                (MovementBlobKind::Text, ValueRef::Text(bytes))
                | (MovementBlobKind::Bytes, ValueRef::Blob(bytes)) => bytes,
                _ => return Ok(false),
            };
            if actual.len() as u64 != blob.length {
                return Ok(false);
            }
            let mut offset = 0;
            while offset < blob.length {
                let count = spool.read(blob, offset, &mut buffer).map_err(spool_error)?;
                if count == 0 || count as u64 > blob.length - offset {
                    return Err(SPOOL_ERROR.into());
                }
                if actual[offset as usize..offset as usize + count] != buffer[..count] {
                    return Ok(false);
                }
                offset += count as u64;
            }
            true
        } else if matches!(native, ValueRef::Blob(bytes) | ValueRef::Text(bytes) if bytes.len() > MOVEMENT_BLOB_INLINE_BYTES)
            && !(equivalent_keys && keys.contains(&index))
        {
            // An ordinary reviewed value is small. Refuse a concurrently enlarged value
            // without copying it out of the native row.
            false
        } else {
            let native = decode_value(native);
            same_value(&native, value)
                || equivalent_keys
                    && keys.contains(&index)
                    && matches!((&native, value), (Value::Text(_), Value::Text(_)))
        };
        if !matches {
            return Ok(false);
        }
    }
    Ok(rows.next().map_err(error)?.is_none())
}
