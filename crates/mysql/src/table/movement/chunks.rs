use super::*;
use datastratum_core::{
    MOVEMENT_BLOB_CHUNK_BYTES, MOVEMENT_BLOB_MAX_BYTES, MOVEMENT_BLOB_ROW_BYTES,
    MovementBlobDigest, MovementBlobHasher, MovementBlobKind, MovementRow, MovementSpool,
};

fn kind(field: &Field) -> Option<MovementBlobKind> {
    match field.kind {
        Kind::Text => Some(MovementBlobKind::Text),
        Kind::Bytes => Some(MovementBlobKind::Bytes),
        _ => None,
    }
}

fn payload_expression(field: &Field) -> String {
    let name = quoted(&field.name);
    if field.kind == Kind::Text {
        text_bytes(&name)
    } else {
        format!("CAST({name} AS BINARY)")
    }
}

fn chunk_projection(field: &Field) -> String {
    if kind(field).is_none() {
        return projection(field);
    }
    let name = quoted(&field.name);
    let raw = payload_expression(field);
    format!(
        "CASE WHEN {name} IS NULL THEN NULL \
         WHEN OCTET_LENGTH({raw})>{CELL_BYTES} THEN CONCAT(X'02', OCTET_LENGTH({raw})) \
         ELSE CONCAT(X'01', {raw}) END"
    )
}

struct Projected {
    row: Row,
    lengths: BTreeMap<usize, (MovementBlobKind, u64)>,
}

fn decode_projection(row: mysql_async::Row, fields: &[&Field]) -> Res<Projected> {
    if row.len() != fields.len() {
        return Err(TableFailure::Changed.into());
    }
    let mut values = Vec::with_capacity(fields.len());
    let mut lengths = BTreeMap::new();
    for (index, (cell, field)) in row.unwrap().into_iter().zip(fields).enumerate() {
        if let Wire::Bytes(encoded) = &cell
            && let Some(kind) = kind(field)
            && let Some(length) = encoded.strip_prefix(&[2])
        {
            let length = std::str::from_utf8(length)
                .ok()
                .and_then(|length| length.parse::<u64>().ok())
                .filter(|&length| length > CELL_BYTES as u64)
                .ok_or(TableFailure::Changed)?;
            lengths.insert(index, (kind, length));
            values.push(Value::Null);
        } else {
            values.push(decode_source(cell, field)?);
        }
    }
    Ok(Projected {
        row: values,
        lengths,
    })
}

fn large_limit(field: &Field) -> TableError {
    TableError::from_movement_read_limit(MovementReadLimit::Cell {
        column: field.name.clone(),
        bytes: MOVEMENT_BLOB_MAX_BYTES,
    })
}

fn spool_io(_: std::io::Error) -> TableError {
    TableFailure::Unavailable.into()
}

fn chunk_size(packet: usize) -> Res<usize> {
    let bytes = MOVEMENT_BLOB_CHUNK_BYTES.min(packet.saturating_sub(256));
    if bytes < 256 {
        return Err(TableFailure::Limit.into());
    }
    Ok(bytes)
}

struct ChunkQuery<'a> {
    path: &'a str,
    predicate: &'a str,
    key: &'a [Wire],
    bytes: usize,
}

impl ChunkQuery<'_> {
    async fn at(&self, conn: &mut Conn, field: &Field, offset: u64, size: usize) -> Res<Vec<u8>> {
        let raw = payload_expression(field);
        let sql = format!(
            "SELECT SUBSTRING({raw}, ?, ?) FROM {} WHERE {} LIMIT 2",
            self.path, self.predicate
        );
        let mut parameters = vec![Wire::UInt(offset + 1), Wire::UInt(size as u64)];
        parameters.extend_from_slice(self.key);
        let result = bounded(async {
            let mut result = conn.exec_iter(sql, parameters).await?;
            let row = result.next().await?.ok_or(TableFailure::Changed)?;
            let data = match row.unwrap().as_mut_slice() {
                [Wire::Bytes(data)] if data.len() == size => std::mem::take(data),
                _ => return Err(TableFailure::Changed.into()),
            };
            if result.next().await?.is_some() {
                return Err(TableFailure::Changed.into());
            }
            result.drop_result().await?;
            Ok(data)
        })
        .await?;
        Ok(result)
    }

    fn slices(&self, length: u64) -> impl Iterator<Item = (u64, usize)> {
        (0..length).step_by(self.bytes).map(move |offset| {
            let size = self.bytes.min((length - offset) as usize);
            (offset, size)
        })
    }
}

fn field_list(fields: &[&Field]) -> String {
    fields
        .iter()
        .map(|field| chunk_projection(field))
        .collect::<Vec<_>>()
        .join(", ")
}

async fn projected(
    conn: &mut Conn,
    sql: &str,
    parameters: Vec<Wire>,
    fields: &[&Field],
    limit: usize,
) -> Res<Vec<Projected>> {
    bounded(async {
        let mut result = conn.exec_iter(sql, parameters).await?;
        let mut rows = Vec::new();
        while let Some(row) = result.next().await? {
            if rows.len() == limit {
                return Err(TableFailure::Changed.into());
            }
            rows.push(decode_projection(row, fields)?);
        }
        result.drop_result().await?;
        Ok(rows)
    })
    .await
}

impl MysqlConnection {
    pub async fn movement_stream_chunked(
        &mut self,
        expected: &MovementTable,
        spool: &MovementSpool,
        output: mpsc::Sender<Vec<MovementRow>>,
    ) -> Res<()> {
        let keys = if expected.primary_key.is_empty() {
            expected.unique_keys.first().map_or(&[][..], Vec::as_slice)
        } else {
            expected.primary_key.as_slice()
        };
        // A keyless table retains the inline source path. Each repeated read of
        // a larger field needs a reviewed, unique identity in the pinned view.
        if keys.is_empty()
            || !expected
                .shape
                .fields
                .iter()
                .any(|field| kind(field).is_some())
        {
            let (sender, mut receiver) = mpsc::channel::<Vec<Row>>(1);
            let forward = async {
                while let Some(page) = receiver.recv().await {
                    output
                        .send(page.into_iter().map(MovementRow::from).collect())
                        .await
                        .map_err(|_| TableFailure::Unavailable)?;
                }
                Ok::<_, TableError>(())
            };
            let (forwarded, read) = tokio::join!(forward, self.movement_stream(expected, sender));
            let read = read.map_err(|error| match error.movement_read_limit() {
                Some(MovementReadLimit::Cell { column, .. })
                    if keys.is_empty()
                        && expected
                            .shape
                            .fields
                            .iter()
                            .any(|field| &field.name == column && kind(field).is_some()) =>
                {
                    TableError::from_movement_read_limit(MovementReadLimit::KeylessCell {
                        column: column.clone(),
                    })
                }
                _ => error,
            });
            return forwarded.and(read);
        }

        self.movement_snapshot().await?;
        let result = async {
            let current = self.movement_admit(expected).await?;
            let fields: Vec<_> = current.shape.fields.iter().collect();
            let indices = keys
                .iter()
                .map(|key| {
                    fields
                        .iter()
                        .position(|field| &field.name == key)
                        .ok_or(TableFailure::Changed)
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let key_names = keys.iter().map(|key| quoted(key)).collect::<Vec<_>>();
            let order = key_names.join(", ");
            let bounds = indices
                .iter()
                .map(|&index| comparison(fields[index]))
                .collect::<Vec<_>>();
            let continuation = format!("WHERE ({order}) > ({})", bounds.join(", "));
            let predicate = key_names
                .iter()
                .zip(&bounds)
                .map(|(name, bound)| format!("{name} = {bound}"))
                .collect::<Vec<_>>()
                .join(" AND ");
            let path = current.shape.qualified();
            let projection = field_list(&fields);
            let limit = PAGE_ROWS.min((PAGE_BYTES / (fields.len() * (CELL_BYTES + 1))).max(1));
            let first = format!("SELECT {projection} FROM {path} ORDER BY {order} LIMIT {limit}");
            let next = format!(
                "SELECT {projection} FROM {path} {continuation} ORDER BY {order} LIMIT {limit}"
            );
            let mut after = Vec::new();
            let mut page = Vec::new();
            let mut page_bytes = 0;
            loop {
                let sql = if after.is_empty() { &first } else { &next };
                let rows = projected(&mut self.conn, sql, after.clone(), &fields, limit).await?;
                let last_page = rows.len() < limit;
                for Projected { row, lengths } in rows {
                    if lengths
                        .values()
                        .any(|&(_, length)| length > MOVEMENT_BLOB_MAX_BYTES as u64)
                    {
                        let index = lengths
                            .iter()
                            .find_map(|(&index, &(_, length))| {
                                (length > MOVEMENT_BLOB_MAX_BYTES as u64).then_some(index)
                            })
                            .ok_or(TableFailure::Changed)?;
                        return Err(large_limit(fields[index]));
                    }
                    if lengths.values().map(|&(_, length)| length).sum::<u64>()
                        > MOVEMENT_BLOB_ROW_BYTES as u64
                    {
                        return Err(TableError::from_movement_read_limit(
                            MovementReadLimit::Row {
                                bytes: MOVEMENT_BLOB_ROW_BYTES,
                            },
                        ));
                    }
                    after = indices
                        .iter()
                        .map(|&index| match &row[index] {
                            Value::Null => Err(TableFailure::Invalid.into()),
                            value => parameter(value),
                        })
                        .collect::<Res<Vec<_>>>()?;
                    let query = ChunkQuery {
                        path: &path,
                        predicate: &predicate,
                        key: &after,
                        bytes: chunk_size(current.packet_bytes)?,
                    };
                    let mut values = MovementRow::from(row);
                    for (index, (kind, length)) in lengths {
                        let field = fields[index];
                        let mut writer = spool.start(kind, length).map_err(spool_io)?;
                        for (offset, size) in query.slices(length) {
                            if output.is_closed() {
                                return Err(TableFailure::Unavailable.into());
                            }
                            let data = query.at(&mut self.conn, field, offset, size).await?;
                            writer.push(&data).map_err(spool_io)?;
                        }
                        values
                            .blobs
                            .insert(index, writer.finish().map_err(spool_io)?);
                    }
                    let size = values
                        .values
                        .iter()
                        .map(|value| {
                            16 + match value {
                                Value::Null | Value::Bool(_) => 8,
                                Value::Bytes(data) | Value::NativeBinary(data) => data.len(),
                                Value::Int64(text)
                                | Value::UInt64(text)
                                | Value::Decimal(text)
                                | Value::Float(text)
                                | Value::Text(text)
                                | Value::Temporal(text)
                                | Value::Uuid(text)
                                | Value::Json(text)
                                | Value::NativeText(text) => text.len(),
                            }
                        })
                        .sum::<usize>();
                    if size > PAGE_BYTES {
                        return Err(TableError::from_movement_read_limit(
                            MovementReadLimit::Row { bytes: PAGE_BYTES },
                        ));
                    }
                    let chunked = !values.blobs.is_empty();
                    if !page.is_empty()
                        && (chunked || page.len() == PAGE_ROWS || page_bytes + size > PAGE_BYTES)
                    {
                        output
                            .send(std::mem::take(&mut page))
                            .await
                            .map_err(|_| TableFailure::Unavailable)?;
                        page_bytes = 0;
                    }
                    if chunked {
                        output
                            .send(vec![values])
                            .await
                            .map_err(|_| TableFailure::Unavailable)?;
                    } else {
                        page.push(values);
                        page_bytes += size;
                    }
                }
                if last_page {
                    break;
                }
            }
            if !page.is_empty() {
                output
                    .send(page)
                    .await
                    .map_err(|_| TableFailure::Unavailable)?;
            }
            Ok(())
        }
        .await;
        let rollback = self.table_rollback().await;
        result.and(rollback)
    }
}

impl Bindings<'_> {
    fn chunk_values(&self, row: &MovementRow) -> Res<Row> {
        if row.values.len() != self.fields.len()
            || row.blobs.keys().any(|&i| i >= self.fields.len())
            || row
                .blobs
                .values()
                .fold(0, |size: u64, blob| size.saturating_add(blob.length))
                > MOVEMENT_BLOB_ROW_BYTES as u64
        {
            return Err(TableFailure::Changed.into());
        }
        row.values
            .iter()
            .zip(&self.fields)
            .enumerate()
            .map(|(i, (value, field))| {
                if let Some(blob) = row.blobs.get(&i) {
                    if kind(field) != Some(blob.kind)
                        || value != &Value::Null
                        || self.keys.contains(&i)
                        || !(1..=MOVEMENT_BLOB_MAX_BYTES as u64).contains(&blob.length)
                    {
                        return Err(TableFailure::Invalid.into());
                    }
                    return Ok(Value::Null);
                }
                canonical(field, value)
            })
            .collect()
    }

    async fn projected_chunks(&self, conn: &mut Conn, key: &[Wire]) -> Res<Option<Projected>> {
        let projection = field_list(&self.fields);
        let sql = format!(
            "SELECT {projection} FROM {} WHERE {} LIMIT 2",
            self.path, self.predicate
        );
        let mut rows = projected(conn, &sql, key.to_vec(), &self.fields, 2).await?;
        if rows.len() > 1 {
            return Err(TableFailure::Changed.into());
        }
        Ok(rows.pop())
    }

    async fn verify_chunks(
        &self,
        conn: &mut Conn,
        key: &[Wire],
        expected: &MovementRow,
        values: &Row,
        equivalent_keys: bool,
        spool: &MovementSpool,
    ) -> Res<bool> {
        let Some(actual) = self.projected_chunks(conn, key).await? else {
            return Ok(false);
        };
        if actual.lengths.len() != expected.blobs.len()
            || !self.matches(&actual.row, values, equivalent_keys)
        {
            return Ok(false);
        }
        let query = ChunkQuery {
            path: &self.path,
            predicate: &self.predicate,
            key,
            bytes: chunk_size(self.packet_payload)?,
        };
        let mut reference = vec![0; query.bytes];
        for (&index, blob) in &expected.blobs {
            if actual.lengths.get(&index) != Some(&(blob.kind, blob.length)) {
                return Ok(false);
            }
            for (offset, size) in query.slices(blob.length) {
                if spool
                    .read(blob, offset, &mut reference[..size])
                    .map_err(spool_io)?
                    != size
                    || query.at(conn, self.fields[index], offset, size).await? != reference[..size]
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    async fn stage_chunks(
        &self,
        conn: &mut Conn,
        row: &MovementRow,
        spool: &MovementSpool,
    ) -> Res<()> {
        let bytes = chunk_size(self.packet_payload)?;
        let mut data = vec![0; bytes];
        for (&index, blob) in &row.blobs {
            let variable = format!("@datastratum_movement_{index}");
            command(conn, &format!("SET {variable}=X''")).await?;
            let append = format!("SET {variable}=CONCAT({variable}, ?)");
            let mut offset = 0;
            while offset < blob.length {
                let size = spool.read(blob, offset, &mut data).map_err(spool_io)?;
                bounded(async {
                    conn.exec_drop(&append, (data[..size].to_vec(),)).await?;
                    Ok(())
                })
                .await?;
                offset += size as u64;
            }
            let length: Option<Option<u64>> = bounded(async {
                Ok(conn
                    .query_first(format!("SELECT OCTET_LENGTH({variable})"))
                    .await?)
            })
            .await?;
            if length.flatten() != Some(blob.length) {
                return Err(TableFailure::Limit.into());
            }
        }
        Ok(())
    }

    fn bound_chunks(
        &self,
        row: &MovementRow,
        values: &Row,
        indices: &[usize],
    ) -> Res<(Vec<String>, Vec<Wire>)> {
        let mut expressions = Vec::with_capacity(indices.len());
        let mut parameters = Vec::new();
        for &index in indices {
            if let Some(blob) = row.blobs.get(&index) {
                let variable = format!("@datastratum_movement_{index}");
                expressions.push(match blob.kind {
                    MovementBlobKind::Bytes => variable,
                    MovementBlobKind::Text => format!("CONVERT({variable} USING utf8mb4)"),
                });
            } else {
                expressions.push(movement_bound(self.fields[index]));
                parameters.push(parameter(&values[index])?);
            }
        }
        Ok((expressions, parameters))
    }

    async fn clear_chunks(&self, conn: &mut Conn, row: &MovementRow) -> Res<()> {
        if !row.blobs.is_empty() {
            let variables = row
                .blobs
                .keys()
                .map(|index| format!("@datastratum_movement_{index}=NULL"))
                .collect::<Vec<_>>()
                .join(", ");
            command(conn, &format!("SET {variables}")).await?;
        }
        Ok(())
    }
}

impl MysqlConnection {
    #[allow(clippy::too_many_arguments)]
    pub async fn movement_write_chunked<F, V>(
        &mut self,
        expected: &MovementTable,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        mode: MovementWriteMode,
        spool: &MovementSpool,
        mut current: F,
    ) -> Res<(MovementWrite, Vec<MovementRowDisposition>)>
    where
        F: FnMut() -> V,
        V: Future<Output = bool>,
    {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{Append, InsertMissing, UpdateOnly, Upsert};
        if rows.is_empty()
            || rows.len() > PAGE_ROWS
            || expected
                .write_blocker
                .is_some_and(|reason| mode != UpdateOnly || reason != INSERT_BLOCKER)
        {
            return Err(TableFailure::Invalid.into());
        }
        if mode != Append {
            command(
                &mut self.conn,
                "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            )
            .await?;
        }
        self.table_begin(true).await?;
        let result = async {
            let admitted = self.movement_admit(expected).await?;
            let binding = Bindings::new(&admitted, match_columns, columns)?;
            let all = (0..binding.fields.len()).collect::<Vec<_>>();
            let updates = all.iter().copied().filter(|index| !binding.keys.contains(index)).collect::<Vec<_>>();
            if mode != UpdateOnly && binding.fields.iter().any(|field| !field.insert)
                || matches!(mode, UpdateOnly | Upsert) && updates.iter().any(|&index| !binding.fields[index].update)
            {
                return Err(TableFailure::Invalid.into());
            }
            let key_lock = match (mode, self.report.family) {
                (InsertMissing, Some(Family::Mysql)) => "FOR SHARE",
                (InsertMissing, Some(Family::Mariadb)) => "LOCK IN SHARE MODE",
                _ => "FOR UPDATE",
            };
            let lookup = format!("SELECT 1 FROM {} WHERE {} LIMIT 1 {key_lock}", binding.path, binding.predicate);
            command(&mut self.conn, "SET SESSION sql_mode=CONCAT_WS(',',NULLIF(@@sql_mode,''),IF(FIND_IN_SET('STRICT_ALL_TABLES',@@sql_mode),NULL,'STRICT_ALL_TABLES'),IF(FIND_IN_SET('NO_AUTO_VALUE_ON_ZERO',@@sql_mode),NULL,'NO_AUTO_VALUE_ON_ZERO'))").await?;

            let mut dispositions = Vec::with_capacity(rows.len());
            for row in rows {
                if !current().await {
                    return Err(TableFailure::Changed.into());
                }
                let values = binding.chunk_values(row)?;
                let key = binding.key(&values)?;
                // Only the reviewed key chooses the duplicate disposition. A
                // different native unique constraint still rejects the batch.
                let exists = mode != Append && bounded(async {
                    Ok(self.conn.exec_first::<u8, _, _>(&lookup, key.clone()).await?.is_some())
                }).await?;
                let skip = match mode {
                    Append => false,
                    InsertMissing => exists,
                    UpdateOnly => !exists || updates.is_empty(),
                    Upsert => exists && updates.is_empty(),
                };
                if skip {
                    dispositions.push(Skipped);
                    continue;
                }
                binding.stage_chunks(&mut self.conn, row, spool).await?;
                if !current().await {
                    return Err(TableFailure::Changed.into());
                }
                let disposition = if exists {
                    let (expressions, mut params) = binding.bound_chunks(row, &values, &updates)?;
                    params.extend_from_slice(&key);
                    let assignments = updates.iter().zip(expressions).map(|(&index, expression)| {
                        format!("{} = {expression}", quoted(&binding.fields[index].name))
                    }).collect::<Vec<_>>().join(", ");
                    let update = format!("UPDATE {} SET {assignments} WHERE {}", binding.path, binding.predicate);
                    bounded(async {
                        self.conn.exec_drop(update, params).await?;
                        if self.conn.affected_rows() > 1 {
                            return Err(TableFailure::Changed.into());
                        }
                        Ok(())
                    }).await?;
                    Updated
                } else {
                    let (expressions, params) = binding.bound_chunks(row, &values, &all)?;
                    let insert = format!("{}({})", binding.insert, expressions.join(", "));
                    bounded(async {
                        self.conn.exec_drop(insert, params).await?;
                        if self.conn.affected_rows() != 1 {
                            return Err(TableFailure::Changed.into());
                        }
                        Ok(())
                    }).await?;
                    Inserted
                };
                binding.clear_chunks(&mut self.conn, row).await?;
                if !binding.verify_chunks(&mut self.conn, &key, row, &values, disposition == Updated, spool).await? {
                    return Err(TableFailure::Changed.into());
                }
                dispositions.push(disposition);
            }
            if !current().await {
                return Err(TableFailure::Changed.into());
            }
            Ok(dispositions)
        }.await;
        match result {
            Ok(dispositions) => match command(&mut self.conn, "COMMIT").await {
                Ok(()) => {
                    self.usable = true;
                    Ok((MovementWrite::Committed, dispositions))
                }
                Err(error) => Ok((MovementWrite::Unknown(error), Vec::new())),
            },
            Err(error) => {
                let rollback = self.table_rollback().await;
                // Dispose of session variables left by a failed staging pass.
                self.usable = false;
                if rollback.is_ok() {
                    Ok((MovementWrite::Rejected(error), Vec::new()))
                } else {
                    Ok((MovementWrite::Unknown(error), Vec::new()))
                }
            }
        }
    }

    pub async fn movement_verify_chunked(
        &mut self,
        expected: &MovementTable,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        equivalent_keys: bool,
        spool: &MovementSpool,
    ) -> Res<u64> {
        self.movement_snapshot().await?;
        let result = async {
            let admitted = self.movement_admit(expected).await?;
            let binding = Bindings::new(&admitted, match_columns, columns)?;
            let mut verified = 0;
            for row in rows {
                let values = binding.chunk_values(row)?;
                let key = binding.key(&values)?;
                if binding
                    .verify_chunks(&mut self.conn, &key, row, &values, equivalent_keys, spool)
                    .await?
                {
                    verified += 1;
                }
            }
            Ok(verified)
        }
        .await;
        let rollback = self.table_rollback().await;
        result.and_then(|verified| rollback.map(|()| verified))
    }

    pub async fn movement_observe_chunked(
        &mut self,
        expected: &MovementTable,
        match_columns: &[String],
        columns: &[String],
        keys: &[Row],
        mut observe: impl FnMut(Option<Row>, BTreeMap<usize, MovementBlobDigest>) + Send,
    ) -> Res<()> {
        if !(1..=PAGE_ROWS).contains(&keys.len()) {
            return Err(TableFailure::Limit.into());
        }
        self.movement_snapshot().await?;
        let result = async {
            let admitted = self.movement_admit(expected).await?;
            let binding = Bindings::new(&admitted, match_columns, columns)?;
            for key in keys {
                if key.len() != binding.keys.len() {
                    return Err(TableFailure::Invalid.into());
                }
                let key = key
                    .iter()
                    .zip(&binding.keys)
                    .map(|(value, &index)| {
                        if value == &Value::Null {
                            return Err(TableFailure::Invalid.into());
                        }
                        parameter(&canonical(binding.fields[index], value)?)
                    })
                    .collect::<Res<Vec<_>>>()?;
                let Some(actual) = binding.projected_chunks(&mut self.conn, &key).await? else {
                    observe(None, BTreeMap::new());
                    continue;
                };
                let query = ChunkQuery {
                    path: &binding.path,
                    predicate: &binding.predicate,
                    key: &key,
                    bytes: chunk_size(binding.packet_payload)?,
                };
                let mut digests = BTreeMap::new();
                for (index, (kind, length)) in actual.lengths {
                    let field = binding.fields[index];
                    if length > MOVEMENT_BLOB_MAX_BYTES as u64 {
                        return Err(large_limit(field));
                    }
                    let mut hasher = MovementBlobHasher::new(kind, length);
                    for (offset, size) in query.slices(length) {
                        let data = query.at(&mut self.conn, field, offset, size).await?;
                        hasher.push(&data).map_err(spool_io)?;
                    }
                    digests.insert(index, hasher.finish().map_err(spool_io)?);
                }
                observe(Some(actual.row), digests);
            }
            Ok(())
        }
        .await;
        let rollback = self.table_rollback().await;
        result.and(rollback)
    }
}
