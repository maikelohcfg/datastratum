use super::{
    DataMovement, NativePair, Plan,
    adapter::{self, BatchWrite, Commit, NativeObjects, Relational, Table},
    journal::Boundary,
    mapping, schema,
};
use datastratum_core::{
    DiagramObjectRef, MovementEngine, MovementPhase, MovementReceipt, MovementStep, Row,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;
use uuid::Uuid;

type Result<T> = std::result::Result<T, End>;

enum End {
    Failed(String),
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
}

impl Running {
    fn update(&mut self, message: &str, boundary: Boundary) -> Result<()> {
        self.receipt.message = message.into();
        self.app
            .publish(self.id, &self.receipt, boundary)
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
        self.update("Copying and verifying rows.", Boundary::Verified)
    }

    fn stop_with(&mut self, result: Result<()>) {
        let effect = self.rows_committed > 0 || self.receipt.steps_committed > 0;
        let (phase, reason) = match result {
            Ok(()) => (MovementPhase::Verified, "The destination confirmed the writes and independent readback matched.".into()),
            Err(End::Stopped) => (MovementPhase::Stopped, "Stopped at a write boundary. The receipt includes any committed and verified work.".into()),
            Err(End::Failed(reason)) => (if effect { MovementPhase::Partial } else { MovementPhase::Failed }, reason),
            Err(End::Unknown(reason)) => (MovementPhase::OutcomeUnknown, reason),
        };
        self.receipt.phase = phase;
        let _ = self.update(&reason, Boundary::Terminal);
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
) {
    let mut running = Running {
        app,
        id,
        receipt,
        stop,
        rows_committed: 0,
        rows_verified: 0,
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
            )
            .await
        }
        Plan::Migrate {
            source,
            destination,
            plan,
        } => migrate(&mut running, source.as_ref(), destination.as_ref(), plan).await,
        Plan::Native {
            source,
            destination,
            objects,
        } => native(&mut running, source.as_ref(), destination.as_ref(), objects).await,
    };
    running.stop_with(result);
}

fn valid_page(rows: &[Row]) -> Result<()> {
    let bytes = rows.iter().flatten().try_fold(0_usize, |size, cell| {
        use datastratum_core::Value;
        let cell_size = match cell {
            Value::Null | Value::Bool(_) => 8,
            Value::Bytes(bytes) | Value::NativeBinary(bytes) => bytes.len(),
            Value::Int64(value)
            | Value::UInt64(value)
            | Value::Decimal(value)
            | Value::Float(value)
            | Value::Text(value)
            | Value::Temporal(value)
            | Value::Uuid(value)
            | Value::Json(value)
            | Value::NativeText(value) => value.len(),
        };
        size.checked_add(cell_size.saturating_add(16))
    });
    if rows.is_empty()
        || rows.len() > adapter::PAGE_ROWS
        || bytes.is_none_or(|bytes| bytes > adapter::PAGE_BYTES)
    {
        return Err(End::Failed(
            "The source page exceeded the data movement limit.".into(),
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
) -> Result<()> {
    running.check_stop()?;
    source.check_current().await?;
    destination.check_current().await?;
    if source.inspect(&from.object).await?.as_ref() != Some(from)
        || destination.inspect(&to.object).await?.as_ref() != Some(to)
    {
        return Err(End::Failed(
            "The source or destination definition changed after review.".into(),
        ));
    }
    let (sender, mut pages) = mpsc::channel(1);
    let read = async { source.stream(from, sender).await.map_err(End::from) };
    let write = async move {
        while let Some(rows) = pages.recv().await {
            running.check_stop()?;
            valid_page(&rows)?;
            let rows = mapping.rows(rows, from.columns.len())?;
            valid_page(&rows)?;
            source.check_current().await?;
            destination.check_current().await?;
            running.update("Dispatching an approved row batch.", Boundary::Dispatch)?;
            let write = destination.append(to, &mapping.columns, &rows).await?;
            let count = rows.len() as u64;
            let proof = write_evidence(running, &write, count)?;
            if write.outcome == Commit::Unknown {
                let checked = match proof {
                    Some(proof) if destination.check_current().await.is_ok() => destination
                        .verify(to, &mapping.columns, &rows, proof)
                        .await
                        .ok(),
                    _ => None,
                };
                return Err(unknown_commit(&write, checked));
            }
            let proof = proof.ok_or_else(|| {
                End::Failed(
                    "The destination committed a batch without returning verifiable evidence."
                        .into(),
                )
            })?;
            destination.check_current().await?;
            let verified = destination
                .verify(to, &mapping.columns, &rows, proof)
                .await?;
            running.row_verification(verified, count)?;
        }
        Ok(())
    };
    let (read, write) = tokio::join!(read, write);
    write?;
    read?;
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
            running.update(
                "The destination acknowledged the schema change.",
                Boundary::Acknowledged,
            )
        }
    }
}

async fn anchored_table(destination: &dyn Relational, created: &Table) -> Result<Table> {
    let current = super::table(destination, &created.object).await?;
    if !current.same_physical_object(created) {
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
) -> Result<()> {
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
    let mut created = Vec::with_capacity(plan.tables.len());
    for (definition, step) in plan.tables.iter().zip(&plan.create) {
        if matches!(
            destination.endpoint().engine,
            MovementEngine::Sqlite | MovementEngine::Duckdb
        ) {
            for dependency in &definition.source.foreign_keys {
                let target =
                    DiagramObjectRef::new(&definition.destination.schema, &dependency.target.name);
                check_anchor(destination, &created, &target).await?;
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
        copy(running, source, destination, from, &to, &mapping).await?;
    }
    for step in &plan.finish {
        running.check_stop()?;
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
    }
    running.receipt.steps_verified = running.receipt.steps_committed;
    running.update(
        "Checked the destination schema from a fresh session.",
        Boundary::Verified,
    )?;
    Ok(())
}

async fn native(
    running: &mut Running,
    source: &dyn NativeObjects,
    destination: &dyn NativeObjects,
    objects: Vec<NativePair>,
) -> Result<()> {
    for pair in objects {
        running.check_stop()?;
        source.check_current().await?;
        destination.check_current().await?;
        if source.inspect(&pair.from.object).await?.as_ref() != Some(&pair.from)
            || destination.inspect(&pair.to).await? != pair.existing
        {
            return Err(End::Failed(
                "A native source or destination object changed after review.".into(),
            ));
        }
        let to = if let Some(schema) = pair.schema {
            let latest = source.schema(&pair.from).await?;
            if latest.object != pair.from
                || latest.definition != schema.definition
                || !latest.issues.is_empty()
            {
                return Err(End::Failed(
                    "The original native definition changed after review.".into(),
                ));
            }
            running.check_stop()?;
            source.check_current().await?;
            destination.check_current().await?;
            destination.check_schema_destination(&pair.to).await?;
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
                End::Failed(
                    "The freshly read destination did not contain the created object.".into(),
                )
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
            pair.existing.ok_or_else(|| {
                End::Failed("The approved destination object is unavailable.".into())
            })?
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
                if rows.is_empty()
                    || rows.len() > adapter::PAGE_ROWS
                    || bytes.is_none_or(|size| size > adapter::PAGE_BYTES)
                {
                    return Err(End::Failed(
                        "The document or key page exceeded the data movement limit.".into(),
                    ));
                }
                source.check_current().await?;
                destination.check_current().await?;
                running.update("Dispatching an approved native batch.", Boundary::Dispatch)?;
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
                    End::Failed(
                        "The destination committed a batch without verifiable evidence.".into(),
                    )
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
    }
    Ok(())
}
