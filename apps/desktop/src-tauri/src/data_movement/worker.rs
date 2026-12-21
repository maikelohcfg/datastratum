use super::{
    DataMovement, NativePair, Plan,
    adapter::{
        self, BatchWrite, Commit, KeyedWrite, NativeObjects, ReadError, ReadLimit, Relational,
        RowDisposition, SourceLimit, Table,
    },
    batch,
    journal::{Boundary, Detail},
    mapping, recovery, schema,
};
use datastratum_core::{
    DiagramObjectRef, MOVEMENT_BLOB_CHUNK_BYTES, MOVEMENT_INLINE_VALUE_OVERHEAD_BYTES,
    MovementBlobKind, MovementEngine, MovementPhase, MovementReceipt, MovementRow, MovementSpool,
    MovementStep, MovementTablePhase, MovementTableReceipt, MovementWriteMode, Row, Value,
    movement_inline_bytes, movement_inline_value_bytes,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::File,
    io::{BufRead, BufReader, BufWriter, Seek, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::mpsc;
use uuid::Uuid;

type Result<T> = std::result::Result<T, End>;

enum End {
    Failed(String),
    Limit(SourceLimit),
    Unknown(String),
    Stopped,
}

impl From<String> for End {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

struct Running {
    app: DataMovement,
    id: Uuid,
    receipt: MovementReceipt,
    stop: Arc<AtomicBool>,
    rows_committed: u64,
    rows_verified: u64,
    batch: Option<batch::State>,
    active_table: Option<usize>,
    /// The source engine and start, for the usage statistics event at the end.
    usage: (datastratum_core::UsageEngine, std::time::Instant),
}

impl Running {
    fn update(&mut self, message: &str, boundary: Boundary) -> Result<()> {
        self.update_with_page(message, boundary, None)
    }

    fn update_with_page(
        &mut self,
        message: &str,
        boundary: Boundary,
        evidence: Option<&batch::VerifiedPage>,
    ) -> Result<()> {
        self.update_event(message, boundary, evidence, None)
    }

    fn update_event(
        &mut self,
        message: &str,
        boundary: Boundary,
        evidence: Option<&batch::VerifiedPage>,
        detail: Option<Detail<'_>>,
    ) -> Result<()> {
        if boundary != Boundary::Dispatch && self.receipt.phase != MovementPhase::OutcomeUnknown {
            self.receipt.verification_target = None;
        }
        self.receipt.message = message.into();
        self.app
            .publish(
                self.id,
                &self.receipt,
                boundary,
                self.batch.as_ref(),
                evidence,
                detail,
            )
            .map_err(End::from)
    }

    fn dispatch_rows(
        &mut self,
        destination: &dyn Relational,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        mode: MovementWriteMode,
    ) -> Result<()> {
        let recovery = recovery::Evidence::capture_rows(
            destination,
            table,
            match_columns,
            columns,
            rows,
            mode,
        );
        self.receipt.verification_target = recovery.as_ref().map(recovery::Evidence::target);
        self.receipt.message = "Dispatching an approved row batch.".into();
        self.app
            .publish(
                self.id,
                &self.receipt,
                Boundary::Dispatch,
                self.batch.as_ref(),
                None,
                recovery.as_ref().map(Detail::Recovery),
            )
            .map_err(End::from)
    }

    fn check_stop(&self) -> Result<()> {
        if self.stop.load(Ordering::Acquire) {
            Err(End::Stopped)
        } else {
            Ok(())
        }
    }

    fn row_commit(&mut self, count: u64) -> Result<()> {
        self.rows_committed += count;
        self.receipt.rows_committed = self.rows_committed.to_string();
        self.update(
            "Checking the committed rows from a fresh destination session.",
            Boundary::Acknowledged,
        )
    }

    fn row_verification(&mut self, verified: u64, expected: u64) -> Result<()> {
        self.record_verification(verified, expected, None)
    }

    fn record_verification(
        &mut self,
        verified: u64,
        expected: u64,
        evidence: Option<&batch::VerifiedPage>,
    ) -> Result<()> {
        if verified > expected {
            return Err(End::Failed(
                "The fresh destination report exceeded the submitted batch.".into(),
            ));
        }
        self.rows_verified += verified;
        self.receipt.rows_verified = self.rows_verified.to_string();
        if verified != expected {
            return Err(End::Failed(
                "The fresh destination read did not match all approved mapped values.".into(),
            ));
        }
        self.update_with_page("Copying and verifying rows.", Boundary::Verified, evidence)
    }

    fn table_receipt(&mut self, index: usize) -> &mut MovementTableReceipt {
        &mut self
            .receipt
            .tables
            .as_mut()
            .expect("retained table receipts")[index]
    }

    fn activate_table(&mut self, index: usize, message: &str) -> Result<()> {
        self.active_table = Some(index);
        let table = self.table_receipt(index);
        table.phase = MovementTablePhase::Running;
        table.message = message.into();
        self.update(message, Boundary::Idle)
    }

    fn finish_table(&mut self, index: usize) -> Result<()> {
        let table = self.table_receipt(index);
        table.phase = MovementTablePhase::Verified;
        table.message = "Destination readback matched.".into();
        self.active_table = None;
        self.update("Finished a verified table.", Boundary::Verified)
    }

    fn stop_with(&mut self, result: Result<()>) {
        let effect = self.rows_committed > 0 || self.receipt.steps_committed > 0;
        let failed = if effect {
            MovementPhase::Partial
        } else {
            MovementPhase::Failed
        };
        let (phase, reason, limit) = match result {
            Ok(()) => (MovementPhase::Verified, "The destination confirmed the writes and independent readback matched.".into(), None),
            Err(End::Stopped) => (MovementPhase::Stopped, "Stopped at a write boundary. The receipt includes any committed and verified work.".into(), None),
            Err(End::Failed(reason)) => (failed, reason, None),
            Err(End::Limit(limit)) => (failed, limit.message(), Some(limit)),
            Err(End::Unknown(reason)) => (MovementPhase::OutcomeUnknown, reason, None),
        };
        self.receipt.phase = phase;
        crate::usage_statistics::finished(
            datastratum_core::UsageOperationKind::Transfer,
            self.usage.0,
            match phase {
                MovementPhase::Verified => datastratum_core::UsageOutcome::Completed,
                MovementPhase::Stopped => datastratum_core::UsageOutcome::Cancelled,
                MovementPhase::OutcomeUnknown => datastratum_core::UsageOutcome::Unknown,
                _ => datastratum_core::UsageOutcome::Failed,
            },
            Some(self.rows_committed),
            self.usage.1.elapsed(),
        );
        if let (Some(batch), Some(tables)) = (&self.batch, self.receipt.tables.as_mut()) {
            for (index, table) in tables.iter_mut().enumerate() {
                let own_limit = limit
                    .as_ref()
                    .is_some_and(|limit| limit.table == table.source);
                let preflight_failed = self.active_table == Some(index)
                    && matches!(phase, MovementPhase::Failed | MovementPhase::Partial);
                if table.phase != MovementTablePhase::Running
                    && !((own_limit || preflight_failed)
                        && table.phase == MovementTablePhase::Pending)
                {
                    continue;
                }
                let effect = table.rows_inserted != "0"
                    || table.rows_updated != "0"
                    || batch.tables[index].created;
                table.phase =
                    if phase == MovementPhase::OutcomeUnknown && self.active_table == Some(index) {
                        MovementTablePhase::OutcomeUnknown
                    } else if phase == MovementPhase::Stopped {
                        MovementTablePhase::Stopped
                    } else if effect {
                        MovementTablePhase::Partial
                    } else {
                        MovementTablePhase::Failed
                    };
                table.message.clone_from(&reason);
            }
            self.receipt.resumable =
                Some(phase != MovementPhase::OutcomeUnknown && batch::resumable(tables, batch));
        }
        let _ = self.update_event(
            &reason,
            Boundary::Terminal,
            None,
            limit.as_ref().map(Detail::SourceLimit),
        );
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.receipt.phase == MovementPhase::Running {
            self.stop_with(Err(End::Unknown(
                "The movement worker ended without confirming its last write boundary.".into(),
            )));
        }
    }
}

pub(super) async fn run(
    app: DataMovement,
    id: Uuid,
    plan: Plan,
    receipt: MovementReceipt,
    stop: Arc<AtomicBool>,
    batch: Option<batch::State>,
) {
    let engine = crate::usage_statistics::movement_engine(match &plan {
        Plan::Copy { source, .. } | Plan::Migrate { source, .. } => source.endpoint().engine,
        Plan::Native { source, .. } => source.endpoint().engine,
        Plan::Batch(plan) => plan.source.endpoint().engine,
        Plan::NativeBatch(plan) => plan.source.endpoint().engine,
    });
    crate::usage_statistics::feature(datastratum_core::UsageFeature::Transfer, engine);
    let mut running = Running {
        usage: (engine, std::time::Instant::now()),
        app,
        id,
        rows_committed: receipt
            .rows_committed
            .parse()
            .expect("typed retained count"),
        rows_verified: receipt.rows_verified.parse().expect("typed retained count"),
        receipt,
        stop,
        batch,
        active_table: None,
    };
    let result = match plan {
        Plan::Copy {
            source,
            destination,
            from,
            to,
            mapping,
        } => {
            copy(
                &mut running,
                source.as_ref(),
                destination.as_ref(),
                &from,
                &to,
                &mapping,
                None,
            )
            .await
        }
        Plan::Migrate {
            source,
            destination,
            plan,
        } => {
            migrate(
                &mut running,
                source.as_ref(),
                destination.as_ref(),
                plan,
                BTreeMap::new(),
            )
            .await
        }
        Plan::Native {
            source,
            destination,
            objects,
        } => native(&mut running, source.as_ref(), destination.as_ref(), objects).await,
        Plan::Batch(plan) => relational_batch(&mut running, *plan).await,
        Plan::NativeBatch(plan) => native_batch(&mut running, *plan).await,
    };
    running.stop_with(result);
}

fn source_limit(database: &str, table: &DiagramObjectRef, limit: ReadLimit) -> End {
    End::Limit(SourceLimit {
        table: table.clone(),
        database: database.into(),
        limit,
    })
}

fn source_error(database: &str, table: &DiagramObjectRef, error: ReadError) -> End {
    match error {
        ReadError::Other(error) => End::Failed(error),
        ReadError::Limit(limit) => source_limit(database, table, limit),
    }
}

fn valid_page(rows: &[MovementRow], database: &str, table: &DiagramObjectRef) -> Result<()> {
    let bytes = movement_inline_bytes(rows.iter().flat_map(|row| &row.values));
    if rows.is_empty() {
        return Err(End::Failed(
            "The source returned an empty transfer batch.".into(),
        ));
    }
    if rows.len() > adapter::PAGE_ROWS || bytes.is_none_or(|bytes| bytes > adapter::PAGE_BYTES) {
        return Err(source_limit(database, table, ReadLimit::Batch));
    }
    if rows.iter().any(|row| {
        row.blobs.iter().any(|(&index, blob)| {
            row.values.get(index) != Some(&datastratum_core::Value::Null)
                || !(1..=datastratum_core::MOVEMENT_BLOB_MAX_BYTES as u64).contains(&blob.length)
        })
    }) {
        return Err(End::Failed(
            "The source returned an invalid transfer payload descriptor.".into(),
        ));
    }
    let row_limit = datastratum_core::MOVEMENT_BLOB_ROW_BYTES;
    if rows.iter().any(|row| {
        row.blobs
            .values()
            .fold(0, |size: u64, blob| size.saturating_add(blob.length))
            > row_limit as u64
    }) {
        return Err(source_limit(
            database,
            table,
            ReadLimit::RowBytes(row_limit),
        ));
    }
    Ok(())
}

pub(super) const SNAPSHOT_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
const SNAPSHOT_ERROR: &str = "The desktop could not read or save the private transfer snapshot. Check available disk space and access to the local application data folder.";
const MANIFEST_VERSION: &str = "v2:";

struct Snapshot {
    file: BufReader<File>,
    spool: MovementSpool,
    manifest: Manifest,
    bytes: u64,
}

struct Manifest {
    current: String,
    legacy: Option<String>,
}

impl Manifest {
    fn matches(&self, previous: &str) -> bool {
        self.current == previous || self.legacy.as_deref() == Some(previous)
    }
}

struct ManifestHasher {
    current: Sha256,
    legacy: Option<Sha256>,
}

impl ManifestHasher {
    fn new(previous: Option<&str>) -> Self {
        Self {
            current: Sha256::new(),
            legacy: previous
                .filter(|digest| {
                    digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .map(|_| Sha256::new()),
        }
    }

    fn row(&mut self, row: &MovementRow, spool: &MovementSpool) -> Result<()> {
        let encoded = if row.blobs.is_empty() {
            serde_json::to_vec(&row.values)
        } else {
            let fingerprints = row
                .blobs
                .iter()
                .map(|(&index, blob)| (index, blob.fingerprint()))
                .collect::<BTreeMap<_, _>>();
            serde_json::to_vec(&(&row.values, fingerprints))
        }
        .map_err(|_| SNAPSHOT_ERROR.to_owned())?;
        frame_row(&mut self.current, &encoded);
        if let Some(legacy) = &mut self.legacy {
            if row.blobs.is_empty() {
                frame_row(legacy, &encoded);
            } else if let Some(rows) = legacy_rows(std::slice::from_ref(row), spool)? {
                let encoded =
                    serde_json::to_vec(&rows[0]).map_err(|_| SNAPSHOT_ERROR.to_owned())?;
                frame_row(legacy, &encoded);
            } else {
                self.legacy = None;
            }
        }
        Ok(())
    }

    fn finish(self) -> Manifest {
        Manifest {
            current: format!("{MANIFEST_VERSION}{:x}", self.current.finalize()),
            legacy: self.legacy.map(|digest| format!("{:x}", digest.finalize())),
        }
    }
}

fn frame_row(digest: &mut Sha256, encoded: &[u8]) {
    digest.update((encoded.len() as u64).to_be_bytes());
    digest.update(encoded);
}

/// Recover the old representation only if these values could have fit in an
/// original inline page. A larger value proves the old snapshot has changed.
fn legacy_rows(rows: &[MovementRow], spool: &MovementSpool) -> Result<Option<Vec<Row>>> {
    let mut remaining = adapter::PAGE_BYTES as u64;
    for row in rows {
        for (index, value) in row.values.iter().enumerate() {
            let bytes = row.blobs.get(&index).map_or_else(
                || movement_inline_value_bytes(value) as u64,
                |blob| {
                    blob.length
                        .saturating_add(MOVEMENT_INLINE_VALUE_OVERHEAD_BYTES as u64)
                },
            );
            let Some(budget) = remaining.checked_sub(bytes) else {
                return Ok(None);
            };
            remaining = budget;
        }
    }
    let mut restored = Vec::with_capacity(rows.len());
    for row in rows {
        let mut values = row.values.clone();
        for (&index, blob) in &row.blobs {
            let value = values
                .get_mut(index)
                .ok_or_else(|| SNAPSHOT_ERROR.to_owned())?;
            let mut bytes = vec![0; blob.length as usize];
            let mut offset = 0;
            for chunk in bytes.chunks_mut(MOVEMENT_BLOB_CHUNK_BYTES) {
                let read = spool
                    .read(blob, offset, chunk)
                    .map_err(|_| SNAPSHOT_ERROR.to_owned())?;
                if read != chunk.len() {
                    return Err(End::Failed(SNAPSHOT_ERROR.into()));
                }
                offset += read as u64;
            }
            *value = match blob.kind {
                MovementBlobKind::Text => {
                    Value::Text(String::from_utf8(bytes).map_err(|_| SNAPSHOT_ERROR.to_owned())?)
                }
                MovementBlobKind::Bytes => Value::Bytes(bytes),
            };
        }
        restored.push(values);
    }
    Ok(Some(restored))
}

#[test]
fn movement_resume_matches_legacy_materialized_values_only_when_bytes_match() {
    let spool = MovementSpool::new(tempfile::tempfile().unwrap(), 512 * 1024);
    let text = "📦\t\"\n\0".repeat(4096);
    let bytes = [0, 255, 128, 165].repeat(8192);
    assert_eq!(text.len(), 32 * 1024);
    assert_eq!(bytes.len(), 32 * 1024);
    let inline = vec![
        Value::Int64("1".into()),
        Value::Text(text.clone()),
        Value::Bytes(bytes.clone()),
        Value::Null,
    ];
    let original_json = serde_json::to_vec(&inline).unwrap();
    let mut old = Sha256::new();
    old.update((original_json.len() as u64).to_be_bytes());
    old.update(&original_json);
    let old = format!("{:x}", old.finalize());

    let put = |kind, data: &[u8]| {
        let mut writer = spool.start(kind, data.len() as u64).unwrap();
        writer.push(data).unwrap();
        writer.finish().unwrap()
    };
    let new_row = |binary: &[u8]| MovementRow {
        values: vec![
            Value::Int64("1".into()),
            Value::Null,
            Value::Null,
            Value::Null,
        ],
        blobs: BTreeMap::from([
            (1, put(MovementBlobKind::Text, text.as_bytes())),
            (2, put(MovementBlobKind::Bytes, binary)),
        ]),
    };
    let hash = |row: &MovementRow, previous: &str| {
        let mut manifest = ManifestHasher::new(Some(previous));
        assert!(manifest.row(row, &spool).is_ok());
        manifest.finish()
    };
    let unchanged = new_row(&bytes);
    let restored = legacy_rows(std::slice::from_ref(&unchanged), &spool)
        .ok()
        .flatten()
        .unwrap();
    assert_eq!(restored, vec![inline]);
    let checked = hash(&unchanged, &old);
    assert!(checked.matches(&old));
    assert!(checked.current.starts_with(MANIFEST_VERSION));

    let offset_changed = new_row(&bytes);
    let resumed_again = hash(&offset_changed, &checked.current);
    assert!(resumed_again.legacy.is_none());
    assert!(resumed_again.matches(&checked.current));

    let mut changed = bytes;
    changed[0] ^= 1;
    let changed = new_row(&changed);
    let checked_changed = hash(&changed, &old);
    assert!(!checked_changed.matches(&old));
    assert!(!checked_changed.matches(&checked.current));
    assert!(
        legacy_rows(&vec![unchanged; 16], &spool)
            .ok()
            .unwrap()
            .is_none()
    );
}

impl Snapshot {
    fn page(&mut self) -> Result<Option<Vec<MovementRow>>> {
        let mut encoded = Vec::new();
        if self
            .file
            .read_until(b'\n', &mut encoded)
            .map_err(|_| SNAPSHOT_ERROR.to_owned())?
            == 0
        {
            return Ok(None);
        }
        let rows = serde_json::from_slice(&encoded).map_err(|_| SNAPSHOT_ERROR.to_owned())?;
        Ok(Some(rows))
    }
}

async fn verify_previous(
    running: &Running,
    destination: &dyn Relational,
    copy: &batch::Copy,
    snapshot: &mut Snapshot,
    processed: u64,
) -> Result<()> {
    let mut consumed = 0;
    let mut buffered = VecDeque::new();
    while consumed < processed {
        running.check_stop()?;
        let report = running
            .app
            .journal()?
            .page(&running.id.to_string(), copy.index, consumed)?;
        let size = report.rows.len();
        if size == 0 || size > adapter::PAGE_ROWS || consumed + size as u64 > processed {
            return Err(End::Failed(
                "The previous transfer checkpoint is inconsistent.".into(),
            ));
        }
        while buffered.len() < size {
            let rows = snapshot.page()?.ok_or_else(|| {
                "The previous write extends past the checked source snapshot.".to_owned()
            })?;
            buffered.extend(rows);
        }
        let mut applied = vec![];
        let mut skipped = vec![];
        for (row, disposition) in buffered.drain(..size).zip(report.rows) {
            match disposition {
                RowDisposition::Inserted | RowDisposition::Updated => applied.push(row),
                RowDisposition::Skipped => skipped.push(row),
            }
        }
        destination.check_current().await?;
        if !applied.is_empty() {
            let proof = report
                .proof
                .as_ref()
                .ok_or_else(|| "The previous write has no verification evidence.".to_owned())?;
            let keyed = copy.mode != MovementWriteMode::Append;
            let matched = if !report.chunked && applied.iter().any(|row| !row.blobs.is_empty()) {
                // Old proofs describe the original inline request. Keep their
                // native verification path after the snapshot manifest upgrades.
                let rows = legacy_rows(&applied, &snapshot.spool)?.ok_or_else(|| {
                    "A previous write exceeds its saved inline verification budget.".to_owned()
                })?;
                if keyed {
                    destination
                        .verify_keyed(
                            &copy.to,
                            &copy.match_columns,
                            &copy.mapping.columns,
                            &rows,
                            proof,
                        )
                        .await?
                } else {
                    destination
                        .verify(&copy.to, &copy.mapping.columns, &rows, proof)
                        .await?
                }
            } else {
                destination
                    .verify_rows(
                        &copy.to,
                        &copy.match_columns,
                        &copy.mapping.columns,
                        &applied,
                        proof,
                        keyed,
                        &snapshot.spool,
                    )
                    .await?
            };
            if matched != applied.len() as u64 {
                return Err(End::Failed("A previously verified destination row changed. No further rows were sent for this resume.".into()));
            }
        }
        if !skipped.is_empty() {
            let positions = match_key_positions(copy)?;
            let keys = skipped
                .into_iter()
                .map(|row| {
                    positions
                        .iter()
                        .map(|&index| row.values[index].clone())
                        .collect()
                })
                .collect::<Vec<Row>>();
            let matched = destination
                .verify_skipped(
                    &copy.to,
                    &copy.match_columns,
                    &copy.match_columns,
                    &keys,
                    copy.mode,
                )
                .await?;
            if matched != keys.len() as u64 {
                return Err(End::Failed("A previously skipped match key changed its presence at the destination. No further rows were sent for this resume.".into()));
            }
        }
        consumed += size as u64;
    }
    snapshot
        .file
        .rewind()
        .map_err(|_| SNAPSHOT_ERROR.to_owned())?;
    Ok(())
}

async fn snapshot(
    running: &Running,
    source: &dyn Relational,
    table: &Table,
    copy: Option<&batch::Copy>,
    capacity: u64,
    previous_manifest: Option<&str>,
) -> Result<Snapshot> {
    let file = running.app.journal()?.spool()?;
    let spool = MovementSpool::new(running.app.journal()?.spool()?, capacity);
    let stop = running.stop.clone();
    let (sender, mut pages) = mpsc::channel(1);
    let database = &source.endpoint().database;
    let read = async {
        source
            .stream_rows(table, &spool, sender)
            .await
            .map_err(|error| source_error(database, &table.object, error))
    };
    let key_positions = match copy {
        Some(copy) => match_key_positions(copy)?,
        None => vec![],
    };
    let write = async {
        let mut snapshot = BufWriter::new(file);
        let mut manifest = ManifestHasher::new(previous_manifest);
        // The temporary index holds only hashes of keys and closes with the staging pass.
        let distinct = if copy.is_some_and(|copy| copy.mode != MovementWriteMode::Append) {
            let connection =
                rusqlite::Connection::open("").map_err(|_| SNAPSHOT_ERROR.to_owned())?;
            connection
                .execute("CREATE TABLE seen (key BLOB PRIMARY KEY) WITHOUT ROWID", [])
                .map_err(|_| SNAPSHOT_ERROR.to_owned())?;
            Some(connection)
        } else {
            None
        };
        while let Some(rows) = pages.recv().await {
            if stop.load(Ordering::Acquire) {
                return Err(End::Stopped);
            }
            valid_page(&rows, database, &table.object)?;
            let rows = if let Some(copy) = copy {
                copy.mapping.rows(rows, table.columns.len())?
            } else {
                rows
            };
            valid_page(&rows, database, &table.object)?;
            check_inline_keys(&rows, &key_positions)?;
            if let Some(distinct) = &distinct {
                let tx = distinct
                    .unchecked_transaction()
                    .map_err(|_| SNAPSHOT_ERROR.to_owned())?;
                {
                    let mut insert = tx
                        .prepare_cached("INSERT INTO seen (key) VALUES (?1) ON CONFLICT DO NOTHING")
                        .map_err(|_| SNAPSHOT_ERROR.to_owned())?;
                    for row in &rows {
                        let digest = key_digest(&row.values, &key_positions)?;
                        if insert
                            .execute([digest.as_slice()])
                            .map_err(|_| SNAPSHOT_ERROR.to_owned())?
                            != 1
                        {
                            return Err(End::Failed(adapter::DUPLICATE_MATCH_KEY.into()));
                        }
                    }
                }
                tx.commit().map_err(|_| SNAPSHOT_ERROR.to_owned())?;
            }
            let encoded = serde_json::to_vec(&rows).map_err(|_| SNAPSHOT_ERROR.to_owned())?;
            spool
                .reserve_inline(encoded.len() as u64 + 1)
                .map_err(|_| source_limit(database, &table.object, ReadLimit::Snapshot))?;
            for row in &rows {
                manifest.row(row, &spool)?;
            }
            snapshot
                .write_all(&encoded)
                .and_then(|()| snapshot.write_all(b"\n"))
                .map_err(|_| SNAPSHOT_ERROR.to_owned())?;
        }
        let mut file = snapshot
            .into_inner()
            .map_err(|_| SNAPSHOT_ERROR.to_owned())?;
        file.rewind().map_err(|_| SNAPSHOT_ERROR.to_owned())?;
        Ok((BufReader::new(file), manifest.finish()))
    };
    let (read, write) = tokio::join!(read, write);
    if spool.limit_reached() {
        return Err(source_limit(database, &table.object, ReadLimit::Snapshot));
    }
    let (file, manifest) = write?;
    read?;
    let bytes = spool.bytes().map_err(|_| SNAPSHOT_ERROR.to_owned())?;
    Ok(Snapshot {
        file,
        manifest,
        bytes,
        spool,
    })
}

fn match_key_positions(copy: &batch::Copy) -> Result<Vec<usize>> {
    key_positions(&copy.mapping.columns, &copy.match_columns)
}

fn key_positions(columns: &[String], keys: &[String]) -> Result<Vec<usize>> {
    keys.iter()
        .map(|key| {
            columns
                .iter()
                .position(|name| name == key)
                .ok_or_else(|| End::Failed("The reviewed match key has no source binding.".into()))
        })
        .collect()
}

fn check_inline_keys(rows: &[MovementRow], key_positions: &[usize]) -> Result<()> {
    if rows.iter().any(|row| {
        key_positions
            .iter()
            .any(|position| row.blobs.contains_key(position))
    }) {
        return Err(End::Failed(
            "A reviewed match key contains a chunked value. Choose another stable key and review the transfer again.".into(),
        ));
    }
    Ok(())
}

fn key_digest(row: &Row, positions: &[usize]) -> Result<[u8; 32]> {
    use datastratum_core::Value;
    let invalid = || {
        End::Failed("A match-key value has no exact destination equality representation.".into())
    };
    let mut digest = Sha256::new();
    for position in positions {
        match &row[*position] {
            Value::Bool(value) => digest.update([0, u8::from(*value)]),
            Value::Int64(value) => {
                digest.update([1]);
                digest.update(value.parse::<i64>().map_err(|_| invalid())?.to_be_bytes())
            }
            Value::UInt64(value) => {
                digest.update([2]);
                digest.update(value.parse::<u64>().map_err(|_| invalid())?.to_be_bytes())
            }
            Value::Text(value) => {
                digest.update([3]);
                digest.update((value.len() as u64).to_be_bytes());
                digest.update(value.as_bytes());
            }
            Value::Uuid(value) => {
                digest.update([4]);
                digest.update(Uuid::parse_str(value).map_err(|_| invalid())?.as_bytes());
            }
            _ => return Err(invalid()),
        }
    }
    Ok(digest.finalize().into())
}

#[test]
fn movement_key_digest_frames_composite_text_and_normalizes_uuid() {
    use datastratum_core::Value::{Text, Uuid};
    let first = vec![Text("ab".into()), Text("c".into())];
    let second = vec![Text("a".into()), Text("bc".into())];
    assert_ne!(
        key_digest(&first, &[0, 1]).ok(),
        key_digest(&second, &[0, 1]).ok()
    );
    let uuid = "f81d4fae-7dec-11d0-a765-00a0c91e6bf6";
    assert_eq!(
        key_digest(&vec![Uuid(uuid.into())], &[0]).ok(),
        key_digest(&vec![Uuid(uuid.to_ascii_uppercase())], &[0]).ok(),
    );
    assert!(key_digest(&vec![Uuid("invalid".into())], &[0]).is_err());
}

async fn check_text_keys(
    running: &Running,
    destination: &dyn Relational,
    copy: &batch::Copy,
    snapshot: &mut Snapshot,
) -> Result<()> {
    if copy.mode == MovementWriteMode::Append
        || destination.text_key_check_description().is_none()
        || !copy.to.has_text_key(&copy.match_columns)
    {
        return Ok(());
    }
    let positions = match_key_positions(copy)?;
    let (sender, receiver) = mpsc::channel(1);
    let input = &mut *snapshot;
    let stream = async move {
        while let Some(rows) = input.page()? {
            running.check_stop()?;
            let keys = rows
                .iter()
                .map(|row| {
                    positions
                        .iter()
                        .map(|&index| row.values[index].clone())
                        .collect()
                })
                .collect();
            if sender.send(keys).await.is_err() {
                break;
            }
        }
        Ok::<_, End>(())
    };
    let check = destination.check_text_keys(&copy.to, &copy.match_columns, receiver);
    let (streamed, checked) = tokio::join!(stream, check);
    streamed?;
    checked?;
    snapshot
        .file
        .rewind()
        .map_err(|_| SNAPSHOT_ERROR.to_owned())?;
    Ok(())
}

async fn relational_batch(running: &mut Running, plan: batch::Plan) -> Result<()> {
    #[cfg(test)]
    let capture = super::performance_fixture::measure(
        &running.app.fixture_timings,
        super::performance_fixture::Stage::Capture,
    );
    let source = plan.source.as_ref();
    let destination = plan.destination.as_ref();
    let mut remaining = SNAPSHOT_LIMIT;
    let mut snapshots = Vec::with_capacity(plan.copies.len());
    running.update(
        "Checking every table and snapshotting reviewed source rows.",
        Boundary::Idle,
    )?;
    for copy in &plan.copies {
        running.check_stop()?;
        running.active_table = Some(copy.index);
        check_pair(source, destination, &copy.from, &copy.to).await?;
        let checkpoint = &running.batch.as_ref().expect("retained batch state").tables[copy.index];
        let previous_manifest = checkpoint.manifest.as_deref();
        let mut snapshot = snapshot(
            running,
            source,
            &copy.from,
            Some(copy),
            remaining,
            previous_manifest,
        )
        .await?;
        remaining -= snapshot.bytes;
        check_text_keys(running, destination, copy, &mut snapshot).await?;
        if previous_manifest.is_some_and(|digest| !snapshot.manifest.matches(digest)) {
            return Err(End::Failed("The reviewed source snapshot differs from the saved transfer. Return to review before making another write decision.".into()));
        }
        if checkpoint.processed != 0 {
            verify_previous(
                running,
                destination,
                copy,
                &mut snapshot,
                checkpoint.processed,
            )
            .await?;
        }
        running.batch.as_mut().expect("retained batch state").tables[copy.index].manifest =
            Some(snapshot.manifest.current.clone());
        snapshots.push(snapshot);
        running.active_table = None;
    }
    let mut creation_snapshots = BTreeMap::new();
    for definition in &plan.creates.tables {
        running.check_stop()?;
        let index =
            created_index(running, &definition.destination).expect("reviewed table receipt");
        running.active_table = Some(index);
        source.check_current().await?;
        destination.check_current().await?;
        let current = super::table(source, &definition.source.table.object).await?;
        if source.schema(&current).await? != definition.source
            || destination
                .inspect(&definition.destination)
                .await?
                .is_some()
        {
            return Err(End::Failed(
                "A source definition changed or a create destination appeared after review.".into(),
            ));
        }
        let checkpoint = &running.batch.as_ref().expect("retained batch state").tables[index];
        let previous_manifest = checkpoint.manifest.as_deref();
        let snapshot = snapshot(
            running,
            source,
            &definition.source.table,
            None,
            remaining,
            previous_manifest,
        )
        .await?;
        remaining -= snapshot.bytes;
        if previous_manifest.is_some_and(|digest| !snapshot.manifest.matches(digest)) {
            return Err(End::Failed(
                "A source table selected for creation no longer matches the saved transfer.".into(),
            ));
        }
        running.batch.as_mut().expect("retained batch state").tables[index].manifest =
            Some(snapshot.manifest.current.clone());
        creation_snapshots.insert(definition.source.table.object.clone(), snapshot);
        running.active_table = None;
    }
    for copy in &plan.copies {
        running.check_stop()?;
        running.active_table = Some(copy.index);
        check_pair(source, destination, &copy.from, &copy.to).await?;
        running.active_table = None;
    }
    running.update(
        "The source snapshots and destination definitions are ready.",
        Boundary::Idle,
    )?;
    #[cfg(test)]
    drop(capture);
    for (copy, mut snapshot) in plan.copies.iter().zip(snapshots) {
        if running.table_receipt(copy.index).phase == MovementTablePhase::Verified {
            continue;
        }
        running.check_stop()?;
        running.activate_table(
            copy.index,
            "Transferring this table from its checked source snapshot.",
        )?;
        check_pair(source, destination, &copy.from, &copy.to).await?;
        let mut prior =
            running.batch.as_ref().expect("retained batch state").tables[copy.index].processed;
        while let Some(mut rows) = snapshot.page()? {
            running.check_stop()?;
            if prior >= rows.len() as u64 {
                prior -= rows.len() as u64;
                continue;
            }
            if prior != 0 {
                rows = rows.split_off(prior as usize);
                prior = 0;
            }
            source.check_current().await?;
            destination.check_current().await?;
            dispatch_copy(running, destination, copy, &rows, &snapshot.spool).await?;
        }
        if prior != 0 {
            return Err(End::Failed(
                "The retained checkpoint exceeds the verified source snapshot.".into(),
            ));
        }
        running.finish_table(copy.index)?;
    }
    migrate(
        running,
        source,
        destination,
        plan.creates,
        creation_snapshots,
    )
    .await
}

fn count(field: &mut String, rows: u64) {
    *field = (field.parse::<u64>().expect("typed retained count") + rows).to_string();
}

async fn dispatch_copy(
    running: &mut Running,
    destination: &dyn Relational,
    copy: &batch::Copy,
    rows: &[MovementRow],
    spool: &MovementSpool,
) -> Result<()> {
    let index = copy.index;
    let keyed = copy.mode != MovementWriteMode::Append;
    running
        .batch
        .as_mut()
        .expect("retained batch state")
        .in_flight = Some(index);
    let match_columns = if keyed {
        &copy.match_columns
    } else {
        &copy.to.primary_key
    };
    running.dispatch_rows(
        destination,
        &copy.to,
        match_columns,
        &copy.mapping.columns,
        rows,
        copy.mode,
    )?;
    #[cfg(test)]
    let write = super::performance_fixture::measure(
        &running.app.fixture_timings,
        super::performance_fixture::Stage::Write,
    );
    let outcome = if keyed {
        destination
            .write_keyed_rows(
                &copy.to,
                &copy.match_columns,
                &copy.mapping.columns,
                rows,
                copy.mode,
                spool,
            )
            .await
    } else {
        destination
            .append_rows(&copy.to, &copy.mapping.columns, rows, spool)
            .await
            .map(|write| KeyedWrite {
                dispositions: vec![RowDisposition::Inserted; rows.len()],
                write,
            })
    };
    #[cfg(test)]
    drop(write);
    let KeyedWrite {
        write,
        dispositions,
    } = match outcome {
        Ok(outcome) => outcome,
        Err(reason) => {
            running
                .batch
                .as_mut()
                .expect("retained batch state")
                .in_flight = None;
            return Err(End::Failed(reason));
        }
    };
    #[cfg(test)]
    if write.outcome == Commit::Committed
        && running
            .app
            .lose_ack_for
            .lock()
            .expect("test acknowledgement")
            .as_ref()
            == Some(&running.id)
    {
        return Err(End::Unknown(
            "The test dropped the native commit acknowledgement.".into(),
        ));
    }
    if write.outcome == Commit::Rejected {
        running
            .batch
            .as_mut()
            .expect("retained batch state")
            .in_flight = None;
        return Err(End::Failed(write.message));
    }
    if dispositions.len() != rows.len() {
        if write.outcome == Commit::Unknown {
            return Err(unknown_commit(&write, None));
        }
        return Err(End::Unknown("The destination acknowledged a write without a complete report of affected or skipped rows.".into()));
    }
    let (mut inserted, mut updated, mut skipped) = (0, 0, 0);
    let mut applied = Vec::with_capacity(rows.len());
    for (row, disposition) in rows.iter().zip(&dispositions) {
        match disposition {
            RowDisposition::Inserted => {
                inserted += 1;
                applied.push(row.clone());
            }
            RowDisposition::Updated => {
                updated += 1;
                applied.push(row.clone());
            }
            RowDisposition::Skipped => skipped += 1,
        }
    }
    if (copy.mode == MovementWriteMode::InsertMissing && updated != 0)
        || (copy.mode == MovementWriteMode::UpdateOnly && inserted != 0)
        || (copy.mode == MovementWriteMode::Upsert
            && skipped != 0
            && copy
                .mapping
                .columns
                .iter()
                .any(|column| !copy.match_columns.contains(column)))
    {
        return Err(End::Unknown(
            "The destination reported an effect outside the reviewed write mode.".into(),
        ));
    }
    #[cfg(test)]
    let fixture_timings = running.app.fixture_timings.clone();
    let verify = async {
        if applied.is_empty() {
            return Ok(0);
        }
        let proof = write.proof.as_ref().ok_or_else(|| {
            "The destination returned no verifiable evidence for its write.".to_owned()
        })?;
        #[cfg(test)]
        let _readback = super::performance_fixture::measure(
            &fixture_timings,
            super::performance_fixture::Stage::Readback,
        );
        destination.check_current().await?;
        destination
            .verify_rows(
                &copy.to,
                match_columns,
                &copy.mapping.columns,
                &applied,
                proof,
                keyed,
                spool,
            )
            .await
    };
    if write.outcome == Commit::Unknown {
        return Err(unknown_commit(&write, None));
    }
    let table = running.table_receipt(index);
    count(&mut table.rows_inserted, inserted);
    count(&mut table.rows_updated, updated);
    count(&mut table.rows_skipped, skipped);
    running.row_commit(inserted + updated)?;
    let verified = verify.await?;
    if verified > inserted + updated {
        return running.row_verification(verified, inserted + updated);
    }
    count(&mut running.table_receipt(index).rows_verified, verified);
    if verified != inserted + updated {
        return running.row_verification(verified, inserted + updated);
    }
    let state = running.batch.as_mut().expect("retained batch state");
    let checkpoint = &mut state.tables[index];
    let report = batch::VerifiedPage {
        table: index,
        start: checkpoint.processed,
        rows: dispositions,
        proof: write.proof,
        chunked: applied.iter().any(|row| !row.blobs.is_empty()),
    };
    checkpoint.processed += rows.len() as u64;
    state.in_flight = None;
    if let Err(reason) = running.record_verification(verified, inserted + updated, Some(&report)) {
        let state = running.batch.as_mut().expect("retained batch state");
        state.in_flight = Some(index);
        state.tables[index].processed = report.start;
        return Err(reason);
    }
    Ok(())
}

async fn check_pair(
    source: &dyn Relational,
    destination: &dyn Relational,
    from: &Table,
    to: &Table,
) -> Result<()> {
    source.check_current().await?;
    destination.check_current().await?;
    if source.inspect(&from.object).await?.as_ref() != Some(from)
        || destination.inspect(&to.object).await?.as_ref() != Some(to)
    {
        return Err(End::Failed(
            "A source or destination definition changed after review.".into(),
        ));
    }
    Ok(())
}

async fn copy(
    running: &mut Running,
    source: &dyn Relational,
    destination: &dyn Relational,
    from: &Table,
    to: &Table,
    mapping: &mapping::Mapping,
    snapshot: Option<&mut Snapshot>,
) -> Result<()> {
    running.check_stop()?;
    check_pair(source, destination, from, to).await?;
    let database = &source.endpoint().database;
    let mut staged;
    let snapshot = match snapshot {
        Some(snapshot) => snapshot,
        None => {
            staged = self::snapshot(running, source, from, None, SNAPSHOT_LIMIT, None).await?;
            &mut staged
        }
    };
    let positions = key_positions(&mapping.columns, &to.primary_key)?;
    while let Some(rows) = snapshot.page()? {
        running.check_stop()?;
        valid_page(&rows, database, &from.object)?;
        let rows = mapping.rows(rows, from.columns.len())?;
        valid_page(&rows, database, &from.object)?;
        check_inline_keys(&rows, &positions)?;
        source.check_current().await?;
        destination.check_current().await?;
        running.dispatch_rows(
            destination,
            to,
            &to.primary_key,
            &mapping.columns,
            &rows,
            MovementWriteMode::Append,
        )?;
        let write = destination
            .append_rows(to, &mapping.columns, &rows, &snapshot.spool)
            .await?;
        if write.outcome == Commit::Unknown {
            return Err(unknown_commit(&write, None));
        }
        let count = rows.len() as u64;
        if write.outcome == Commit::Committed
            && let Some(index) = running.active_table
        {
            self::count(&mut running.table_receipt(index).rows_inserted, count);
        }
        let proof = write_evidence(running, &write, count)?;
        let proof = proof.ok_or_else(|| {
            End::Failed(
                "The destination committed a batch without returning verifiable evidence.".into(),
            )
        })?;
        destination.check_current().await?;
        let verified = destination
            .verify_rows(
                to,
                &to.primary_key,
                &mapping.columns,
                &rows,
                proof,
                false,
                &snapshot.spool,
            )
            .await?;
        if verified <= count
            && let Some(index) = running.active_table
        {
            self::count(&mut running.table_receipt(index).rows_verified, verified);
        }
        running.row_verification(verified, count)?;
    }
    Ok(())
}

fn write_evidence<'a>(
    running: &mut Running,
    write: &'a BatchWrite,
    count: u64,
) -> Result<Option<&'a serde_json::Value>> {
    match write.outcome {
        Commit::Committed => running.row_commit(count)?,
        Commit::Rejected => return Err(End::Failed(write.message.clone())),
        Commit::Unknown => {
            let _ = running.update(
                "Checking independently after an unconfirmed write.",
                Boundary::Dispatch,
            );
        }
    }
    Ok(write.proof.as_ref())
}

fn unknown_commit(write: &BatchWrite, observed: Option<u64>) -> End {
    let detail = observed.map_or_else(String::new, |count| {
        format!(" A fresh read observed {count} matching rows from this batch.")
    });
    End::Unknown(format!(
        "{}{} The commit acknowledgement is still unknown.",
        write.message, detail
    ))
}

async fn apply_step(
    running: &mut Running,
    source: &dyn Relational,
    destination: &dyn Relational,
    step: &MovementStep,
) -> Result<()> {
    running.check_stop()?;
    source.check_current().await?;
    destination.check_current().await?;
    running.update(&step.description, Boundary::Dispatch)?;
    let write = destination.apply_schema(std::slice::from_ref(step)).await?;
    match write.outcome {
        Commit::Rejected => Err(End::Failed(write.message)),
        Commit::Unknown => Err(End::Unknown(format!(
            "{}. {}",
            step.description, write.message
        ))),
        Commit::Committed => {
            running.receipt.steps_committed += 1;
            if let (Some(state), Some(index)) = (running.batch.as_mut(), running.active_table) {
                state.tables[index].created = true;
            }
            running.update(
                "The destination acknowledged the schema change.",
                Boundary::Acknowledged,
            )
        }
    }
}

/// Proof that the created table is still there needs equal identities. A
/// mixed PostgreSQL identity only says the tables might be the same.
pub(super) fn still_created(created: &str, current: &str) -> bool {
    created == current
}

async fn anchored_table(destination: &dyn Relational, created: &Table) -> Result<Table> {
    let current = super::table(destination, &created.object).await?;
    if !still_created(&created.physical_identity, &current.physical_identity) {
        return Err(End::Failed(
            "A destination table was replaced after the application created it.".into(),
        ));
    }
    Ok(current)
}

async fn check_anchor(
    destination: &dyn Relational,
    created: &[Table],
    object: &DiagramObjectRef,
) -> Result<()> {
    let table = created
        .iter()
        .find(|table| &table.object == object)
        .ok_or_else(|| {
            End::Failed("The reviewed dependency has no confirmed destination identity.".into())
        })?;
    anchored_table(destination, table).await?;
    Ok(())
}

async fn migrate(
    running: &mut Running,
    source: &dyn Relational,
    destination: &dyn Relational,
    plan: schema::Plan,
    mut snapshots: BTreeMap<DiagramObjectRef, Snapshot>,
) -> Result<()> {
    if plan.tables.is_empty() {
        return Ok(());
    }
    for definition in &plan.tables {
        running.check_stop()?;
        source.check_current().await?;
        destination.check_current().await?;
        let original = super::table(source, &definition.source.table.object).await?;
        let current = source.schema(&original).await?;
        if current != definition.source
            || destination
                .inspect(&definition.destination)
                .await?
                .is_some()
        {
            return Err(End::Failed(
                "A source definition changed or a migration destination was created after review."
                    .into(),
            ));
        }
    }
    let mut remaining = SNAPSHOT_LIMIT - snapshots.values().map(|item| item.bytes).sum::<u64>();
    for definition in &plan.tables {
        let table = &definition.source.table;
        if !snapshots.contains_key(&table.object) {
            running.check_stop()?;
            let checked = snapshot(running, source, table, None, remaining, None).await?;
            remaining -= checked.bytes;
            snapshots.insert(table.object.clone(), checked);
        }
    }
    let mut created = Vec::with_capacity(plan.tables.len());
    for (definition, step) in plan.tables.iter().zip(&plan.create) {
        running.check_stop()?;
        if matches!(
            destination.endpoint().engine,
            MovementEngine::Sqlite | MovementEngine::Duckdb
        ) {
            for dependency in &definition.source.foreign_keys {
                let target = definition
                    .foreign_targets
                    .get(&dependency.target)
                    .ok_or_else(|| {
                        End::Failed("The reviewed foreign key has no destination identity.".into())
                    })?;
                check_anchor(destination, &created, target).await?;
            }
        }
        if destination
            .inspect(&definition.destination)
            .await?
            .is_some()
        {
            return Err(End::Failed(
                "A migration target appeared after review.".into(),
            ));
        }
        if let Some(index) = created_index(running, &definition.destination) {
            running.activate_table(index, "Creating the reviewed destination table.")?;
            running
                .batch
                .as_mut()
                .expect("retained batch state")
                .creates_started = true;
        }
        apply_step(running, source, destination, step).await?;
        destination.check_current().await?;
        let to = super::table(destination, &definition.destination).await?;
        let current = destination.schema(&to).await?;
        schema::compare(destination.endpoint().engine, definition, &current, false)?;
        created.push(to);
        running.receipt.steps_verified += 1;
        running.update(
            "Checked the new table from a fresh destination session.",
            Boundary::Verified,
        )?;
    }
    for (definition, created) in plan.tables.iter().zip(&created) {
        running.check_stop()?;
        if let Some(index) = created_index(running, &definition.destination) {
            running.activate_table(index, "Copying rows into the newly created table.")?;
        }
        destination.check_current().await?;
        let to = anchored_table(destination, created).await?;
        let current = destination.schema(&to).await?;
        schema::compare(destination.endpoint().engine, definition, &current, false)?;
        let mut issues = Vec::new();
        let from = &definition.source.table;
        let mapping = mapping::review(from, &to, None, &mut Vec::new(), &mut issues);
        if !issues.is_empty() {
            return Err(End::Failed(format!(
                "The created table differs from its reviewed mapping. {}",
                issues.join(" ")
            )));
        }
        copy(
            running,
            source,
            destination,
            from,
            &to,
            &mapping,
            snapshots.get_mut(&from.object),
        )
        .await?;
    }
    for step in &plan.finish {
        running.check_stop()?;
        if let Some(index) = created_index(running, &step.object) {
            running.activate_table(
                index,
                "Applying the reviewed destination constraint or index.",
            )?;
        }
        check_anchor(destination, &created, &step.object).await?;
        if let Some(reference) = &step.reference {
            check_anchor(destination, &created, reference).await?;
        }
        apply_step(running, source, destination, &step.step).await?;
    }
    for (definition, created) in plan.tables.iter().zip(&created) {
        destination.check_current().await?;
        let to = anchored_table(destination, created).await?;
        let observed = destination.schema(&to).await?;
        schema::compare(destination.endpoint().engine, definition, &observed, true)?;
        if let Some(index) = created_index(running, &definition.destination) {
            running.finish_table(index)?;
        }
    }
    running.receipt.steps_verified = running.receipt.steps_committed;
    running.update(
        "Checked the destination schema from a fresh session.",
        Boundary::Verified,
    )?;
    Ok(())
}

fn created_index(running: &Running, destination: &DiagramObjectRef) -> Option<usize> {
    running
        .receipt
        .tables
        .as_ref()?
        .iter()
        .position(|table| table.destination.as_ref() == Some(destination))
}

async fn native(
    running: &mut Running,
    source: &dyn NativeObjects,
    destination: &dyn NativeObjects,
    objects: Vec<NativePair>,
) -> Result<()> {
    for pair in objects {
        native_pair(running, source, destination, pair, None).await?;
    }
    Ok(())
}

async fn native_batch(running: &mut Running, plan: batch::NativePlan) -> Result<()> {
    let source = plan.source.as_ref();
    let destination = plan.destination.as_ref();
    for object in &plan.objects {
        running.check_stop()?;
        check_native_pair(source, destination, &object.pair).await?;
        if let Some(schema) = &object.pair.schema {
            check_native_creation(
                source,
                destination,
                &object.pair.from,
                &object.pair.to,
                schema,
            )
            .await?;
        }
    }
    for object in plan.objects {
        running.check_stop()?;
        running.activate_table(object.index, "Copying the reviewed native object.")?;
        native_pair(
            running,
            source,
            destination,
            object.pair,
            Some((object.index, object.mode)),
        )
        .await?;
        running.finish_table(object.index)?;
    }
    Ok(())
}

async fn check_native_pair(
    source: &dyn NativeObjects,
    destination: &dyn NativeObjects,
    pair: &NativePair,
) -> Result<()> {
    source.check_current().await?;
    destination.check_current().await?;
    if source.inspect(&pair.from.object).await?.as_ref() != Some(&pair.from)
        || destination.inspect(&pair.to).await? != pair.existing
    {
        return Err(End::Failed(
            "A native source or destination object changed after review.".into(),
        ));
    }
    Ok(())
}

async fn check_native_creation(
    source: &dyn NativeObjects,
    destination: &dyn NativeObjects,
    from: &adapter::NativeObject,
    to: &DiagramObjectRef,
    schema: &adapter::NativeSchema,
) -> Result<()> {
    let latest = source.schema(from).await?;
    if latest.object != *from || latest.definition != schema.definition || !latest.issues.is_empty()
    {
        return Err(End::Failed(
            "The original native definition changed after review.".into(),
        ));
    }
    destination.check_schema_destination(to).await?;
    Ok(())
}

async fn native_pair(
    running: &mut Running,
    source: &dyn NativeObjects,
    destination: &dyn NativeObjects,
    pair: NativePair,
    reviewed: Option<(usize, MovementWriteMode)>,
) -> Result<()> {
    running.check_stop()?;
    check_native_pair(source, destination, &pair).await?;
    let to = if let Some(schema) = pair.schema {
        running.check_stop()?;
        source.check_current().await?;
        destination.check_current().await?;
        check_native_creation(source, destination, &pair.from, &pair.to, &schema).await?;
        if let Some(state) = running.batch.as_mut() {
            state.creates_started = true;
        }
        running.update(
            "Dispatching the approved native schema.",
            Boundary::Dispatch,
        )?;
        let write = destination.apply_schema(&schema, &pair.to).await?;
        match write.outcome {
            Commit::Committed => {
                running.receipt.steps_committed += pair.steps;
                running.update(
                    "The destination acknowledged the native schema.",
                    Boundary::Acknowledged,
                )?;
            }
            Commit::Rejected => return Err(End::Failed(write.message)),
            Commit::Unknown => return Err(unknown_commit(&write, None)),
        }
        destination.check_current().await?;
        let observed = destination.inspect(&pair.to).await?.ok_or_else(|| {
            End::Failed("The freshly read destination did not contain the created object.".into())
        })?;
        let observed_schema = destination.schema(&observed).await?;
        if observed_schema.object != observed
            || observed_schema.definition != schema.definition
            || !observed_schema.issues.is_empty()
        {
            return Err(End::Failed(
                "The freshly read native schema differed from the approved definition.".into(),
            ));
        }
        running.receipt.steps_verified += pair.steps;
        running.update(
            "Checked the native schema from a fresh destination session.",
            Boundary::Verified,
        )?;
        observed
    } else {
        pair.existing
            .ok_or_else(|| End::Failed("The approved destination object is unavailable.".into()))?
    };
    let (sender, mut pages) = mpsc::channel(1);
    let read = async { source.stream(&pair.from, sender).await.map_err(End::from) };
    let running = &mut *running;
    let write = async move {
        while let Some(rows) = pages.recv().await {
            running.check_stop()?;
            let bytes = rows.iter().try_fold(0_usize, |size, row| {
                size.checked_add(row.key.len())?.checked_add(row.body.len())
            });
            let limit = if rows.len() == 1 {
                adapter::NATIVE_RECORD_BYTES
            } else {
                adapter::PAGE_BYTES
            };
            if rows.is_empty()
                || rows.len() > adapter::PAGE_ROWS
                || bytes.is_none_or(|size| size > limit)
            {
                return Err(End::Failed(
                    "The document or key page exceeded the data movement limit.".into(),
                ));
            }
            source.check_current().await?;
            destination.check_current().await?;
            running.update("Dispatching an approved native batch.", Boundary::Dispatch)?;
            if let Some((index, mode)) = reviewed {
                dispatch_native(running, destination, &to, &rows, index, mode).await?;
                continue;
            }
            let write = destination.append(&to, &rows).await?;
            let count = rows.len() as u64;
            let proof = write_evidence(running, &write, count)?;
            if write.outcome == Commit::Unknown {
                let checked = match proof {
                    Some(proof) if destination.check_current().await.is_ok() => {
                        destination.verify(&to, &rows, proof).await.ok()
                    }
                    _ => None,
                };
                return Err(unknown_commit(&write, checked));
            }
            let proof = proof.ok_or_else(|| {
                End::Failed("The destination committed a batch without verifiable evidence.".into())
            })?;
            destination.check_current().await?;
            let verified = destination.verify(&to, &rows, proof).await?;
            running.row_verification(verified, count)?;
        }
        Ok(())
    };
    let (read, write) = tokio::join!(read, write);
    write?;
    read?;
    Ok(())
}

async fn dispatch_native(
    running: &mut Running,
    destination: &dyn NativeObjects,
    to: &adapter::NativeObject,
    rows: &[adapter::NativeRecord],
    index: usize,
    mode: MovementWriteMode,
) -> Result<()> {
    let keyed = mode != MovementWriteMode::Append;
    let KeyedWrite {
        write,
        dispositions,
    } = if keyed {
        destination.write_keyed(to, rows, mode).await?
    } else {
        KeyedWrite {
            write: destination.append(to, rows).await?,
            dispositions: vec![RowDisposition::Inserted; rows.len()],
        }
    };
    if write.outcome == Commit::Rejected {
        return Err(End::Failed(write.message));
    }
    if dispositions.len() != rows.len() {
        if write.outcome == Commit::Unknown {
            return Err(unknown_commit(&write, None));
        }
        return Err(End::Unknown(
            "The destination acknowledged a write without a complete native record report.".into(),
        ));
    }
    let mut counts = [0_u64; 3];
    let mut applied = Vec::with_capacity(rows.len());
    for (row, disposition) in rows.iter().zip(dispositions) {
        match disposition {
            RowDisposition::Inserted => {
                counts[0] += 1;
                applied.push(row.clone());
            }
            RowDisposition::Updated => {
                counts[1] += 1;
                applied.push(row.clone());
            }
            RowDisposition::Skipped => counts[2] += 1,
        }
    }
    let [inserted, updated, skipped] = counts;
    if (mode == MovementWriteMode::InsertMissing && updated != 0)
        || (mode == MovementWriteMode::UpdateOnly && inserted != 0)
    {
        return Err(End::Unknown(
            "The destination reported an effect outside the reviewed native write mode.".into(),
        ));
    }
    let verify = async {
        if applied.is_empty() {
            return Ok(0);
        }
        let proof = write.proof.as_ref().ok_or_else(|| {
            "The destination returned no verifiable evidence for its native write.".to_owned()
        })?;
        destination.check_current().await?;
        if keyed {
            destination.verify_keyed(to, &applied, proof).await
        } else {
            destination.verify(to, &applied, proof).await
        }
    };
    if write.outcome == Commit::Unknown {
        return Err(unknown_commit(&write, verify.await.ok()));
    }
    let table = running.table_receipt(index);
    count(&mut table.rows_inserted, inserted);
    count(&mut table.rows_updated, updated);
    count(&mut table.rows_skipped, skipped);
    running.row_commit(inserted + updated)?;
    let verified = verify.await?;
    if verified > inserted + updated {
        return running.row_verification(verified, inserted + updated);
    }
    count(&mut running.table_receipt(index).rows_verified, verified);
    running.row_verification(verified, inserted + updated)
}
