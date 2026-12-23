pub(crate) mod adapter;
mod batch;
pub(crate) mod endpoints;
mod journal;
#[cfg(all(test, feature = "fixtures"))]
mod key_match_fixture;
mod mapping;
#[cfg(test)]
mod performance_fixture;
pub(crate) mod recovery;
mod schema;
pub(crate) mod setups;
#[cfg(test)]
mod tests;
mod worker;

use self::adapter::{NativeObject, NativeObjects, NativeSchema, Relational, Schema, Table};
use self::endpoints::Endpoint;
use self::journal::{Boundary, Journal};
use crate::{sqlserver::SqlServer, workbench_windows::WindowOwner, workspaces::Workspaces};
use datastratum_core::{
    DiagramObjectRef, MovementEndpoint, MovementEndpointId, MovementHistory, MovementMode,
    MovementObjects, MovementPhase, MovementReceipt, MovementRequest, MovementReview, MovementStep,
    MovementTableAction, MovementWriteMode,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};
use tauri::State;
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const REVIEW_LIFETIME: Duration = Duration::from_secs(600);
const ALLOWED_REVIEWS: usize = 32;
const ALLOWED_RECEIPTS: usize = 128;
/// How long review waits for one table's statistics. Shorter than the MySQL
/// driver's 10 second read bound, so a slow read is abandoned here first.
const ESTIMATE_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(5)
};
const STALE: &str = "This review expired or belongs to a different workbench window.";

enum Plan {
    Copy {
        source: Arc<dyn Relational>,
        destination: Arc<dyn Relational>,
        from: Box<Table>,
        to: Box<Table>,
        mapping: mapping::Mapping,
    },
    Migrate {
        source: Arc<dyn Relational>,
        destination: Arc<dyn Relational>,
        plan: schema::Plan,
    },
    Native {
        source: Arc<dyn NativeObjects>,
        destination: Arc<dyn NativeObjects>,
        objects: Vec<NativePair>,
    },
    Batch(Box<batch::Plan>),
    NativeBatch(Box<batch::NativePlan>),
}

struct NativePair {
    from: NativeObject,
    to: DiagramObjectRef,
    existing: Option<NativeObject>,
    schema: Option<NativeSchema>,
    steps: u32,
}

struct Draft {
    owner: String,
    expires: Instant,
    plan: Plan,
    mode: MovementMode,
    source: String,
    destination: String,
    request: Option<MovementRequest>,
    batch: Option<batch::State>,
    resume: Option<(MovementReceipt, batch::State)>,
    setup: Option<setups::Seed>,
}

struct Job {
    owner: String,
    born: Instant,
    history: MovementHistory,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct Pool {
    drafts: HashMap<Uuid, Draft>,
    jobs: HashMap<Uuid, Job>,
}

#[derive(Clone)]
pub(crate) struct DataMovement {
    pool: Arc<Mutex<Pool>>,
    journal: Arc<Result<Journal>>,
    verifying: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    lose_ack_for: Arc<Mutex<Option<Uuid>>>,
    #[cfg(test)]
    fixture_timings: Option<Arc<performance_fixture::Timings>>,
    setups: Arc<Result<setups::Store>>,
}

impl DataMovement {
    /// The id and starting window of each data movement whose receipt still says it is
    /// running. Quitting asks about them. A receipt leaves Running when its worker
    /// publishes an outcome, or, if the worker ends without one, when its guard records
    /// the outcome as unknown.
    pub(crate) fn running_jobs(&self) -> Vec<(Uuid, String)> {
        self.pool
            .lock()
            .map(|pool| {
                pool.jobs
                    .iter()
                    .filter(|(_, job)| job.history.receipt.phase == MovementPhase::Running)
                    .map(|(id, job)| (*id, job.owner.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
    /// Tests elsewhere: a data movement running for `owner`, until [`Self::end_for_test`].
    #[cfg(test)]
    pub(crate) fn running_in(&self, owner: &str) -> Uuid {
        let id = Uuid::new_v4();
        let history = MovementHistory {
            started_at_ms: None,
            mode: MovementMode::Copy,
            source: "source".into(),
            destination: "destination".into(),
            receipt: MovementReceipt {
                id: id.to_string(),
                phase: MovementPhase::Running,
                rows_committed: "0".into(),
                rows_verified: "0".into(),
                steps_committed: 0,
                steps_verified: 0,
                message: String::new(),
                tables: None,
                resumable: None,
                verification_target: None,
                destination_observation: None,
            },
            request: None,
        };
        self.pool.lock().unwrap().jobs.insert(
            id,
            Job {
                owner: owner.to_owned(),
                born: Instant::now(),
                history,
                stop: Arc::default(),
            },
        );
        id
    }
    /// Tests elsewhere: the movement's worker published `phase`.
    #[cfg(test)]
    pub(crate) fn end_for_test(&self, id: Uuid, phase: MovementPhase) {
        if let Some(job) = self.pool.lock().unwrap().jobs.get_mut(&id) {
            job.history.receipt.phase = phase;
        }
    }
    pub fn open(directory: &Path) -> Self {
        Self {
            pool: Arc::default(),
            journal: Arc::new(Journal::open(directory)),
            verifying: Arc::default(),
            #[cfg(test)]
            lose_ack_for: Arc::default(),
            #[cfg(test)]
            fixture_timings: None,
            setups: Arc::new(setups::Store::open(directory)),
        }
    }

    #[cfg(test)]
    pub(crate) fn lose_acknowledgement_for(&self, id: Uuid) {
        *self.lose_ack_for.lock().expect("test acknowledgement") = Some(id);
    }

    fn journal(&self) -> Result<&Journal> {
        self.journal.as_ref().as_ref().map_err(Clone::clone)
    }

    fn setups(&self) -> Result<&setups::Store> {
        self.setups.as_ref().as_ref().map_err(Clone::clone)
    }

    fn pool(&self) -> Result<std::sync::MutexGuard<'_, Pool>> {
        self.pool
            .lock()
            .map_err(|_| "The data movement worker is unavailable.".into())
    }

    fn review(
        &self,
        owner: &str,
        plan: Plan,
        review: &MovementReview,
        batch: Option<batch::State>,
        resume: Option<(MovementReceipt, batch::State)>,
        setup: Option<setups::Seed>,
    ) -> Result<()> {
        let mut pool = self.pool()?;
        let now = Instant::now();
        pool.drafts.retain(|_, draft| draft.expires > now);
        if pool.drafts.len() >= ALLOWED_REVIEWS
            && let Some(oldest) = pool
                .drafts
                .iter()
                .min_by_key(|(_, draft)| draft.expires)
                .map(|(id, _)| *id)
        {
            pool.drafts.remove(&oldest);
        }
        let label =
            |endpoint: &MovementEndpoint| format!("{} / {}", endpoint.name, endpoint.database);
        let object = |name: &DiagramObjectRef| {
            if name.schema.is_empty() {
                name.name.clone()
            } else {
                format!("{}.{}", name.schema, name.name)
            }
        };
        let source = if let Some(tables) = &review.request.tables {
            let count = tables
                .iter()
                .filter(|table| table.action != MovementTableAction::Skip)
                .count();
            format!("{} · {count} tables", label(&review.source))
        } else {
            match review.request.source_objects.as_slice() {
                [one] => format!("{} · {}", label(&review.source), object(one)),
                list => format!("{} · {} objects", label(&review.source), list.len()),
            }
        };
        let destination = if let Some(one) = &review.request.destination_object {
            format!("{} · {}", label(&review.destination), object(one))
        } else if let Some(namespace) = &review.request.destination_namespace {
            format!("{} · {namespace}", label(&review.destination))
        } else {
            label(&review.destination)
        };
        pool.drafts.insert(
            id(&review.id)?,
            Draft {
                owner: owner.into(),
                expires: now + REVIEW_LIFETIME,
                plan,
                mode: review.request.mode,
                source,
                destination,
                request: review
                    .request
                    .tables
                    .as_ref()
                    .map(|_| review.request.clone()),
                batch,
                resume,
                setup,
            },
        );
        Ok(())
    }

    fn publish(
        &self,
        id: Uuid,
        receipt: &MovementReceipt,
        boundary: Boundary,
        batch: Option<&batch::State>,
        evidence: Option<&batch::VerifiedPage>,
        detail: Option<journal::Detail<'_>>,
    ) -> Result<()> {
        let mut pool = self.pool()?;
        let job = pool.jobs.get_mut(&id).ok_or(STALE)?;
        let mut history = job.history.clone();
        history.receipt = receipt.clone();
        let saved = self
            .journal()?
            .save_with_batch(&history, boundary, batch, evidence, detail);
        if saved.is_ok() {
            job.history.receipt = history.receipt;
        } else if boundary == Boundary::Terminal {
            job.history.receipt = history.receipt;
            if let Some(resumable) = job.history.receipt.resumable.as_mut() {
                *resumable = false;
            }
            job.history
                .receipt
                .message
                .push_str(" The final receipt could not be saved locally.");
        }
        saved
    }
}

fn identifier(name: &str) -> bool {
    !name.is_empty() && name.len() <= 4096 && !name.contains('\0')
}

fn object(name: &DiagramObjectRef) -> bool {
    identifier(&name.name) && (name.schema.is_empty() || identifier(&name.schema))
}

fn validate(request: &MovementRequest) -> Result<()> {
    if let Some(tables) = &request.tables {
        return validate_batch(request, tables);
    }
    if request.resume_from.is_some() {
        return Err("Only an explicitly reviewed table batch can be resumed.".into());
    }
    let sources = &request.source_objects;
    if sources.is_empty()
        || sources.len() > schema::MAX_OBJECTS
        || sources.iter().collect::<BTreeSet<_>>().len() != sources.len()
        || sources.iter().any(|source| !object(source))
        || request
            .destination_object
            .as_ref()
            .is_some_and(|name| !object(name))
        || request
            .destination_namespace
            .as_ref()
            .is_some_and(|name| !identifier(name))
        || request.mappings.as_ref().is_some_and(|mappings| {
            mappings.len() > 1024
                || mappings.iter().any(|mapping| {
                    !identifier(&mapping.source) || !identifier(&mapping.destination)
                })
        })
    {
        return Err(
            "Choose a bounded set of valid source and destination objects and mappings.".into(),
        );
    }
    match request.mode {
        MovementMode::Copy
            if sources.len() != 1
                || request.destination_object.is_none()
                || request.destination_namespace.is_some() =>
        {
            Err(
                "Choose one source object and one existing destination object for a data copy."
                    .into(),
            )
        }
        MovementMode::Migrate
            if request.destination_object.is_some() || request.mappings.is_some() =>
        {
            Err("Select a destination namespace and review the new objects for migration.".into())
        }
        _ => Ok(()),
    }
}

fn validate_batch(
    request: &MovementRequest,
    tables: &[datastratum_core::MovementTableRequest],
) -> Result<()> {
    if request.mode != MovementMode::Copy
        || request.destination_object.is_some()
        || request.destination_namespace.is_some()
        || request.mappings.is_some()
        || tables.is_empty()
        || tables.len() > schema::MAX_OBJECTS
        || (request.resume_from.is_none()
            && tables
                .iter()
                .all(|table| table.action == MovementTableAction::Skip))
        || tables
            .iter()
            .map(|table| &table.source)
            .collect::<BTreeSet<_>>()
            .len()
            != tables.len()
        || (!request.source_objects.is_empty()
            && !tables
                .iter()
                .map(|table| &table.source)
                .eq(&request.source_objects))
    {
        return Err("Choose a bounded batch of distinct source tables, including at least one table to transfer.".into());
    }
    for table in tables {
        if !object(&table.source)
            || (table.action != MovementTableAction::Skip
                && table.destination.as_ref().is_none_or(|name| !object(name)))
            || table.mappings.as_ref().is_some_and(|mappings| {
                mappings.len() > 4096
                    || mappings.iter().any(|mapping| {
                        !identifier(&mapping.source) || !identifier(&mapping.destination)
                    })
            })
            || table.match_columns.as_ref().is_some_and(|columns| {
                columns.is_empty()
                    || columns.len() > 64
                    || columns.iter().any(|column| !identifier(column))
            })
        {
            return Err(
                "Each selected table needs valid source, destination and mapping identifiers."
                    .into(),
            );
        }
        if table.action == MovementTableAction::Create
            && (table.mappings.is_some()
                || table.match_columns.is_some()
                || table.write_mode != MovementWriteMode::Append)
        {
            return Err(
                "Creating a table uses its reviewed source definition and strict append.".into(),
            );
        }
    }
    Ok(())
}

async fn table(endpoint: &dyn Relational, name: &DiagramObjectRef) -> Result<Table> {
    endpoint.inspect(name).await?.ok_or_else(|| {
        format!(
            "Table {}.{} is no longer available.",
            name.schema, name.name
        )
    })
}

/// A transfer saves every source row to a private snapshot before its first
/// write, and stops before any write when the snapshot reaches
/// `worker::SNAPSHOT_LIMIT`. That stop is the exact refusal. At review, before
/// any source row is read, the source's own statistics only warn: an estimate
/// can be out of date in either direction (InnoDB's `TABLE_ROWS` after a large
/// DELETE, on an account that may not run ANALYZE TABLE), so it must not keep a
/// transfer that would fit from starting. Each table is given with the number
/// of values its snapshot rows carry.
///
/// The notes are listed in the review's steps: a warning when the estimates
/// need more than the snapshot holds, and, for an engine that keeps row
/// statistics, the tables that had no estimate. A table has none when the
/// engine holds no statistics for it, the server's own time limit stopped the
/// read, or the read did not answer within `ESTIMATE_WAIT`. A read that fails
/// within that wait is an error and fails the review.
async fn snapshot_notes(
    source: &dyn Relational,
    tables: &[(&adapter::Table, usize)],
) -> Result<Vec<MovementStep>> {
    let (mut estimated, mut missing, mut least) = (Vec::new(), Vec::new(), 0u64);
    for &(table, columns) in tables {
        let estimate = tokio::time::timeout(ESTIMATE_WAIT, source.estimated_rows(table))
            .await
            .unwrap_or(Ok(None))?;
        match estimate {
            Some(rows) => {
                least = least.saturating_add(adapter::minimum_snapshot_bytes(rows, columns));
                estimated.push((table_label(&table.object), rows));
            }
            None => missing.push(table_label(&table.object)),
        }
    }
    let limit = worker::SNAPSHOT_LIMIT;
    let mut notes = Vec::new();
    if least > limit {
        estimated.sort_by_key(|&(_, rows)| std::cmp::Reverse(rows));
        let named = estimated
            .iter()
            .map(|(name, rows)| format!("about {} rows in {name}", group(*rows)))
            .collect::<Vec<_>>();
        notes.push(format!(
            "Warning: the source's statistics estimate {}. These rows need at least {:.1} GiB, and a transfer first saves every source row to a private snapshot of at most {} GiB, so this transfer will probably stop at that limit before it writes anything (on a resumed batch, anything more). Statistics can be out of date; ANALYZE TABLE refreshes them where the account may run it.",
            listing(&named),
            least as f64 / f64::from(1u32 << 30),
            limit >> 30,
        ));
    }
    if !missing.is_empty() && source.keeps_row_estimates() {
        notes.push(format!(
            "No row estimate for {}: the source has no statistics for {}, or they did not arrive in time. The transfer still stops at the {} GiB snapshot limit before it writes anything (on a resumed batch, anything more).",
            listing(&missing),
            if missing.len() == 1 { "it" } else { "them" },
            limit >> 30,
        ));
    }
    Ok(notes
        .into_iter()
        .map(|description| MovementStep {
            description,
            statement: None,
        })
        .collect())
}

fn table_label(object: &DiagramObjectRef) -> String {
    if object.schema.is_empty() {
        object.name.clone()
    } else {
        format!("{}.{}", object.schema, object.name)
    }
}

/// Names up to five items, then how many more there are.
fn listing(items: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut named = items.iter().take(SHOWN).cloned().collect::<Vec<_>>();
    if items.len() > SHOWN {
        named.push(format!("{} more tables", items.len() - SHOWN));
    }
    match named.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

async fn capture_schemas(
    source: &dyn Relational,
    objects: &[DiagramObjectRef],
    issues: &mut Vec<String>,
) -> Result<BTreeMap<DiagramObjectRef, Schema>> {
    let mut pending = objects.iter().cloned().collect::<BTreeSet<_>>();
    let mut visited = BTreeSet::new();
    let mut found = BTreeMap::new();
    while let Some(name) = pending.pop_first() {
        if visited.len() >= schema::MAX_OBJECTS {
            issues.push(format!(
                "This migration needs more than {} tables including foreign-key dependencies.",
                schema::MAX_OBJECTS
            ));
            break;
        }
        if !visited.insert(name.clone()) {
            continue;
        }
        source.check_current().await?;
        let descriptor = match source.inspect(&name).await {
            Ok(Some(descriptor)) => descriptor,
            Ok(None) => {
                issues.push(format!(
                    "Dependency {}.{} is missing or cannot be read.",
                    name.schema, name.name
                ));
                continue;
            }
            Err(error) => return Err(error),
        };
        match source.schema(&descriptor).await {
            Ok(schema) => {
                pending.extend(
                    schema
                        .foreign_keys
                        .iter()
                        .map(|key| key.target.clone())
                        .filter(|key| !visited.contains(key)),
                );
                found.insert(name, schema);
            }
            Err(error) => issues.push(format!("{}.{}. {error}", name.schema, name.name)),
        }
    }
    Ok(found)
}

async fn review_relational(
    source: Arc<dyn Relational>,
    destination: Arc<dyn Relational>,
    review: &mut MovementReview,
) -> Result<Option<Plan>> {
    let request = &review.request;
    let issues = &mut review.issues;
    if let Some(file) = source.local_file_identity()
        && destination.local_file_identity() == Some(file)
    {
        issues.push("Choose a different destination file. The native writer needs access that the source snapshot holds on this file.".into());
        return Ok(None);
    }
    match request.mode {
        MovementMode::Copy => {
            let from = table(source.as_ref(), &request.source_objects[0]).await?;
            let to = table(
                destination.as_ref(),
                request
                    .destination_object
                    .as_ref()
                    .expect("validated destination"),
            )
            .await?;
            if (from.object == to.object && request.source == request.destination)
                || (from.same_physical_object(&to)
                    && review.source.engine == review.destination.engine)
            {
                issues.push(adapter::same_object_issue(
                    &from.physical_identity,
                    &to.physical_identity,
                    "Source and destination identify the same native table.",
                ));
            }
            review.source_columns = from.columns.iter().map(adapter::Column::info).collect();
            review.destination_columns = to.columns.iter().map(adapter::Column::info).collect();
            let mapping = mapping::review(
                &from,
                &to,
                request.mappings.as_deref(),
                &mut review.mappings,
                issues,
            );
            // A single-table copy spools every source column, mapped or not.
            review
                .steps
                .extend(snapshot_notes(source.as_ref(), &[(&from, from.columns.len())]).await?);
            if let Some(notice) = &from.source_notice {
                review.steps.push(MovementStep {
                    description: notice.clone(),
                    statement: None,
                });
            }
            review.steps.push(MovementStep {
                description:
                    "Append rows and independently read back every mapped value by primary key."
                        .into(),
                statement: None,
            });
            for bound in &review.mappings {
                if bound.issue.is_none()
                    && from
                        .columns
                        .iter()
                        .any(|column| column.name == bound.mapping.source && column.nullable)
                    && to
                        .columns
                        .iter()
                        .any(|column| column.name == bound.mapping.destination && !column.nullable)
                {
                    review.steps.push(MovementStep {
                        description: format!("Stop before writing any batch with NULL in {} → {}. Earlier committed batches remain at the destination.", bound.mapping.source, bound.mapping.destination),
                        statement: None,
                    });
                }
            }
            Ok(Some(Plan::Copy {
                source,
                destination,
                from: Box::new(from),
                to: Box::new(to),
                mapping,
            }))
        }
        MovementMode::Migrate => {
            if !destination.can_apply_schema() {
                issues.push("The destination cannot apply a reviewed schema migration.".into());
            }
            let engine = review.destination.engine;
            let expected = schema::namespace(engine, &review.destination.database);
            let namespace = request.destination_namespace.as_deref().unwrap_or(expected);
            if matches!(
                engine,
                datastratum_core::MovementEngine::Sqlite
                    | datastratum_core::MovementEngine::Mysql
                    | datastratum_core::MovementEngine::Mariadb
            ) && namespace != expected
            {
                issues.push(format!(
                    "This destination is bound to the {expected} namespace."
                ));
            }
            let schemas = capture_schemas(source.as_ref(), &request.source_objects, issues).await?;
            let plan = schema::plan(review.source.engine, engine, namespace, schemas, issues);
            let sources = plan
                .tables
                .iter()
                .map(|definition| {
                    (
                        &definition.source.table,
                        definition.source.table.columns.len(),
                    )
                })
                .collect::<Vec<_>>();
            review
                .steps
                .extend(snapshot_notes(source.as_ref(), &sources).await?);
            for definition in &plan.tables {
                destination.check_current().await?;
                if destination
                    .inspect(&definition.destination)
                    .await?
                    .is_some()
                {
                    let name = &definition.destination;
                    issues.push(format!(
                        "{}.{} already exists at the destination.",
                        name.schema, name.name
                    ));
                }
            }
            review.steps.extend(plan.conversions.iter().cloned());
            review.steps.extend(plan.create.iter().cloned());
            review
                .steps
                .extend(plan.tables.iter().map(|definition| MovementStep {
                    description: format!(
                        "Copy and verify rows for {}.{}",
                        definition.destination.schema, definition.destination.name
                    ),
                    statement: None,
                }));
            review
                .steps
                .extend(plan.finish.iter().map(|step| step.step.clone()));
            Ok(Some(Plan::Migrate {
                source,
                destination,
                plan,
            }))
        }
    }
}

async fn review_native(
    source: Arc<dyn NativeObjects>,
    destination: Arc<dyn NativeObjects>,
    review: &mut MovementReview,
) -> Result<Option<Plan>> {
    use datastratum_core::MovementEngine::{Mongodb, Redis, Valkey};
    if !matches!(
        (review.source.engine, review.destination.engine),
        (Mongodb, Mongodb) | (Redis | Valkey, Redis | Valkey)
    ) {
        review.issues.push(
            "The selected engines have no exact conversion between their native objects.".into(),
        );
        return Ok(None);
    }
    if review.request.mappings.is_some() {
        review
            .issues
            .push("Native documents and keys use their original identifiers and values.".into());
        return Ok(None);
    }
    if matches!(review.source.engine, Redis | Valkey) {
        review.steps.push(MovementStep {
            description: "Copy exact binary strings and compatible native key types, preserving absolute expiry. Occupied keys cause a conflict.".into(),
            statement: None,
        });
        review.steps.push(MovementStep {
            description:
                "SCAN reads a live keyspace. Pause other writes to the source for a stable copy."
                    .into(),
            statement: None,
        });
    } else if review.source.engine == Mongodb {
        review.steps.push(MovementStep {
            description: "MongoDB uses a snapshot when the source topology supports it. Writes to a standalone source can change which documents the copy sees.".into(),
            statement: None,
        });
    }
    let mut objects = Vec::new();
    for name in &review.request.source_objects {
        let from = source
            .inspect(name)
            .await?
            .ok_or_else(|| format!("Object {} is no longer available.", name.name))?;
        let mut pair = NativePair {
            from,
            to: name.clone(),
            existing: None,
            schema: None,
            steps: 0,
        };
        match review.request.mode {
            MovementMode::Copy => {
                pair.to = review
                    .request
                    .destination_object
                    .clone()
                    .expect("validated destination");
                let existing = destination
                    .inspect(&pair.to)
                    .await?
                    .ok_or_else(|| "The destination object is no longer available.".to_owned())?;
                if adapter::same_physical_identity(
                    &pair.from.physical_identity,
                    &existing.physical_identity,
                ) || (review.request.source == review.request.destination
                    && pair.from.object == pair.to)
                {
                    review.issues.push(adapter::same_object_issue(
                        &pair.from.physical_identity,
                        &existing.physical_identity,
                        "Source and destination identify the same native object.",
                    ));
                }
                pair.existing = Some(existing);
            }
            MovementMode::Migrate => {
                pair.to.schema = review
                    .request
                    .destination_namespace
                    .as_deref()
                    .unwrap_or(&review.destination.database)
                    .into();
                match source.schema(&pair.from).await {
                    Ok(schema) => {
                        if schema.object != pair.from {
                            return Err(
                                "The native schema no longer matches the reviewed source object."
                                    .into(),
                            );
                        }
                        review.issues.extend(schema.issues.iter().cloned());
                        match destination.plan_schema(&schema, &pair.to) {
                            Ok(steps) => {
                                pair.steps = steps.len() as u32;
                                review.steps.extend(steps);
                                pair.schema = Some(schema);
                            }
                            Err(error) => review.issues.push(error),
                        }
                    }
                    Err(error) => review.issues.push(error),
                }
                let existing = destination.inspect(&pair.to).await?;
                if matches!(review.destination.engine, Redis | Valkey) {
                    match existing {
                        Some(existing) => {
                            if adapter::same_physical_identity(
                                &pair.from.physical_identity,
                                &existing.physical_identity,
                            ) {
                                review.issues.push(
                                    "Source and destination identify the same native keyspace."
                                        .into(),
                                );
                            }
                            pair.existing = Some(existing);
                        }
                        None => review
                            .issues
                            .push("The destination logical keyspace is unavailable.".into()),
                    }
                } else if existing.is_some() {
                    review.issues.push(format!(
                        "{} already exists at the destination.",
                        pair.to.name
                    ));
                }
                if let Err(error) = destination.check_schema_destination(&pair.to).await {
                    review.issues.push(error);
                }
            }
        }
        review.steps.push(MovementStep {
            description: format!("Copy and verify native values for {}", pair.to.name),
            statement: None,
        });
        objects.push(pair);
    }
    Ok(Some(Plan::Native {
        source,
        destination,
        objects,
    }))
}

#[tauri::command]
pub(crate) async fn data_movement_endpoints(
    owner: WindowOwner,
    workspaces: State<'_, Workspaces>,
    sqlserver: State<'_, SqlServer>,
) -> Result<Vec<MovementEndpoint>> {
    Ok(endpoints::list(&workspaces, &sqlserver, owner.label()).await)
}

#[tauri::command]
pub(crate) async fn data_movement_objects(
    owner: WindowOwner,
    workspaces: State<'_, Workspaces>,
    sqlserver: State<'_, SqlServer>,
    endpoint: MovementEndpointId,
    after: Option<DiagramObjectRef>,
) -> Result<MovementObjects> {
    if after.as_ref().is_some_and(|cursor| !object(cursor)) {
        return Err("The object page cursor is invalid.".into());
    }
    let endpoint = endpoints::open(&workspaces, &sqlserver, owner.label(), &endpoint).await?;
    endpoint.check_current().await?;
    endpoint.list(after).await
}

#[tauri::command]
pub(crate) async fn data_movement_review(
    owner: WindowOwner,
    workspaces: State<'_, Workspaces>,
    sqlserver: State<'_, SqlServer>,
    movement: State<'_, DataMovement>,
    request: MovementRequest,
) -> Result<MovementReview> {
    let (review, _) = review_request(
        owner.label(),
        &workspaces,
        &sqlserver,
        &movement,
        request,
        None,
    )
    .await?;
    Ok(review)
}

async fn review_request(
    owner: &str,
    workspaces: &Workspaces,
    sqlserver: &SqlServer,
    movement: &DataMovement,
    mut request: MovementRequest,
    saved: Option<&setups::Seed>,
) -> Result<(MovementReview, Vec<DiagramObjectRef>)> {
    validate(&request)?;
    if let Some(prior) = request.resume_from.as_mut() {
        *prior = id(prior)?.to_string();
    }
    let source = endpoints::open(workspaces, sqlserver, owner, &request.source).await?;
    let destination = endpoints::open(workspaces, sqlserver, owner, &request.destination).await?;
    source.check_current().await?;
    destination.check_current().await?;
    if let Some(saved) = saved {
        saved.check_routes(&source, &destination)?;
    }
    let routes = [source.setup_binding(), destination.setup_binding()];
    let relational =
        matches!(source, Endpoint::Relational(_)) && matches!(destination, Endpoint::Relational(_));
    let id = Uuid::new_v4();
    let mut review = MovementReview {
        id: id.to_string(),
        source: source.info().clone(),
        destination: destination.info().clone(),
        request,
        source_columns: vec![],
        destination_columns: vec![],
        mappings: vec![],
        steps: vec![],
        issues: vec![],
        tables: None,
        setup_available: None,
    };
    if let Some(reason) = &review.destination.write_blocker {
        review.issues.push(reason.clone());
    }
    if matches!(
        review.source.engine,
        datastratum_core::MovementEngine::Duckdb
    ) || matches!(
        review.destination.engine,
        datastratum_core::MovementEngine::Duckdb
    ) {
        review.steps.push(MovementStep {
            description: "DuckDB checks the selected file and table definition before native requests. An external table replacement with the same name and definition can retain the same identity evidence.".into(),
            statement: None,
        });
    }
    let mut batch_state = None;
    let mut resume_receipt = None;
    let plan = match (source, destination) {
        (Endpoint::Relational(source), Endpoint::Relational(destination))
            if review.request.tables.is_some() =>
        {
            let (plan, current) = batch::review(source, destination, &mut review).await?;
            batch_state = Some(current);
            plan.map(|plan| Plan::Batch(Box::new(plan)))
        }
        (Endpoint::Relational(source), Endpoint::Relational(destination)) => {
            review_relational(source, destination, &mut review).await?
        }
        (Endpoint::Native(source), Endpoint::Native(destination))
            if review.request.tables.is_some() =>
        {
            let (plan, current) = batch::review_native(source, destination, &mut review).await?;
            batch_state = Some(current);
            plan.map(|plan| Plan::NativeBatch(Box::new(plan)))
        }
        (Endpoint::Native(source), Endpoint::Native(destination)) => {
            review_native(source, destination, &mut review).await?
        }
        _ => {
            review.issues.push(
                "These endpoints use different data models. No exact conversion is available."
                    .into(),
            );
            None
        }
    };
    if let Some(saved) = saved {
        let changed = saved.mark_changes(&mut review, batch_state.as_ref());
        return Ok((review, changed));
    }
    if let Some(current) = batch_state.as_mut() {
        current.routes.clone_from(&routes);
    }
    if review.issues.is_empty()
        && let Some(current) = batch_state.as_mut()
        && let Some(prior) = &review.request.resume_from
    {
        let prior = self::id(prior)?;
        let (mut history, previous) = movement
            .journal()?
            .read_batch(owner, &prior.to_string())?
            .ok_or_else(|| {
                "The previous batch receipt is unavailable or cannot be resumed.".to_owned()
            })?;
        let original = history
            .request
            .as_ref()
            .ok_or("The previous receipt has no retained table review.")?;
        let relational_plan = match &plan {
            Some(Plan::Batch(plan)) => Some(plan.as_ref()),
            _ => None,
        };
        match current
            .continue_from(
                &previous,
                original,
                &review.request,
                &mut history.receipt,
                relational_plan,
            )
            .await
        {
            Err(error) => review.issues.push(error),
            Ok(repaired) => {
                resume_receipt = Some((history.receipt, previous));
                review.steps.insert(0, MovementStep {
                    description: if repaired {
                        "Continue with the revised table mapping after checking the retained verified row boundaries."
                    } else {
                        "Recheck the source contents and continue after each saved verified row boundary."
                    }.into(),
                    statement: None,
                });
            }
        }
    }
    if review.issues.is_empty()
        && let Some(plan) = plan
    {
        let [source_binding, destination_binding] = routes;
        let setup = source_binding
            .zip(destination_binding)
            .and_then(|(source, destination)| {
                setups::Seed::from_review(
                    &review,
                    batch_state.as_ref()?,
                    source,
                    destination,
                    relational,
                )
            });
        review.setup_available = setup.as_ref().map(|_| true);
        movement.review(owner, plan, &review, batch_state, resume_receipt, setup)?;
    }
    Ok((review, vec![]))
}

fn id(text: &str) -> Result<Uuid> {
    Uuid::parse_str(text).map_err(|_| STALE.into())
}

#[tauri::command]
pub(crate) fn data_movement_start(
    owner: WindowOwner,
    workspaces: State<'_, Workspaces>,
    movement: State<'_, DataMovement>,
    review_id: String,
) -> Result<MovementReceipt> {
    let id = id(&review_id)?;
    let mut pool = movement.pool()?;
    if let Some(job) = pool.jobs.get(&id) {
        return if job.owner == owner.label() {
            Ok(job.history.receipt.clone())
        } else {
            Err(STALE.into())
        };
    }
    let draft = pool
        .drafts
        .get(&id)
        .filter(|draft| draft.owner == owner.label() && draft.expires > Instant::now())
        .ok_or(STALE)?;
    let slot = workspaces.jobs().admit()?;
    let mut receipt = draft
        .resume
        .as_ref()
        .map(|(receipt, _)| receipt.clone())
        .unwrap_or_else(|| MovementReceipt {
            id: review_id.clone(),
            phase: MovementPhase::Running,
            rows_committed: "0".into(),
            rows_verified: "0".into(),
            steps_committed: 0,
            steps_verified: 0,
            message: "Checking the reviewed source and destination.".into(),
            tables: draft
                .request
                .as_ref()
                .and_then(|request| request.tables.as_ref())
                .map(|tables| batch::receipts(tables)),
            resumable: draft.batch.as_ref().map(|_| false),
            verification_target: None,
            destination_observation: None,
        });
    receipt.id = review_id;
    receipt.phase = MovementPhase::Running;
    receipt.message = "Checking the reviewed source and destination.".into();
    if let Some(resumable) = receipt.resumable.as_mut() {
        *resumable = false;
    }
    if let Some(tables) = receipt.tables.as_mut() {
        for table in tables {
            if !matches!(
                table.phase,
                datastratum_core::MovementTablePhase::Verified
                    | datastratum_core::MovementTablePhase::Skipped
            ) {
                table.phase = datastratum_core::MovementTablePhase::Pending;
                table.message = "Waiting to continue.".into();
            }
        }
    }
    let history = MovementHistory {
        started_at_ms: Some(datastratum_export_jobs::now_ms()),
        mode: draft.mode,
        source: draft.source.clone(),
        destination: draft.destination.clone(),
        receipt: receipt.clone(),
        request: draft.request.clone(),
    };
    movement.journal()?.begin_run(
        owner.label(),
        &history,
        draft.batch.as_ref(),
        draft.resume.as_ref().map(|(_, prior)| prior),
    )?;
    let draft = pool.drafts.remove(&id).expect("validated review");
    if let Some((prior, _)) = draft.resume.as_ref()
        && let Ok(prior) = self::id(&prior.id)
        && let Some(job) = pool.jobs.get_mut(&prior)
    {
        job.history.receipt.resumable = Some(false);
    }
    if pool.jobs.len() >= ALLOWED_RECEIPTS
        && let Some(oldest) = pool
            .jobs
            .iter()
            .filter(|(_, job)| job.history.receipt.phase != MovementPhase::Running)
            .min_by_key(|(_, job)| job.born)
            .map(|(id, _)| *id)
    {
        pool.jobs.remove(&oldest);
    }
    let stop = Arc::new(AtomicBool::new(false));
    pool.jobs.insert(
        id,
        Job {
            owner: draft.owner,
            born: Instant::now(),
            history,
            stop: stop.clone(),
        },
    );
    let result = receipt.clone();
    let app = movement.inner().clone();
    tauri::async_runtime::spawn(async move {
        let _slot = slot;
        worker::run(app, id, draft.plan, receipt, stop, draft.batch).await;
    });
    Ok(result)
}

#[tauri::command]
pub(crate) fn data_movement_status(
    owner: WindowOwner,
    movement: State<'_, DataMovement>,
    review_id: String,
) -> Result<Option<MovementReceipt>> {
    let id = id(&review_id)?;
    if let Some(receipt) = movement
        .pool()?
        .jobs
        .get(&id)
        .filter(|job| job.owner == owner.label())
        .map(|job| job.history.receipt.clone())
    {
        return Ok(Some(receipt));
    }
    Ok(movement
        .journal()?
        .read(owner.label(), &review_id)?
        .map(|history| history.receipt))
}

#[tauri::command]
pub(crate) async fn data_movement_verify(
    owner: WindowOwner,
    workspaces: State<'_, Workspaces>,
    sqlserver: State<'_, SqlServer>,
    movement: State<'_, DataMovement>,
    review_id: String,
    destination: MovementEndpointId,
) -> Result<MovementReceipt> {
    let id = id(&review_id)?;
    let _verifying = movement
        .verifying
        .try_lock()
        .map_err(|_| "A destination check is already running.")?;
    let journal = movement.journal()?;
    let review_id = id.to_string();
    let evidence = journal.recovery(owner.label(), &review_id)?;
    let _slot = workspaces.jobs().admit()?;
    let observation = tokio::time::timeout(Duration::from_secs(30), async {
        let endpoint =
            endpoints::open(&workspaces, &sqlserver, owner.label(), &destination).await?;
        let Endpoint::Relational(endpoint) = endpoint else {
            return Err(recovery::CHANGED.into());
        };
        evidence.check(endpoint.as_ref()).await
    })
    .await
    .map_err(|_| "The read-only destination check timed out.")??;
    let receipt = journal.record_observation(owner.label(), &review_id, observation)?;
    if let Some(job) = movement.pool()?.jobs.get_mut(&id) {
        job.history.receipt.destination_observation = receipt.destination_observation.clone();
        return Ok(job.history.receipt.clone());
    }
    Ok(receipt)
}

#[tauri::command]
pub(crate) fn data_movement_stop(
    owner: WindowOwner,
    movement: State<'_, DataMovement>,
    review_id: String,
) -> Result<MovementReceipt> {
    let id = id(&review_id)?;
    let pool = movement.pool()?;
    let job = pool
        .jobs
        .get(&id)
        .filter(|job| job.owner == owner.label())
        .ok_or(STALE)?;
    job.stop.store(true, std::sync::atomic::Ordering::Release);
    Ok(job.history.receipt.clone())
}

#[tauri::command]
pub(crate) fn data_movement_history(
    owner: WindowOwner,
    movement: State<'_, DataMovement>,
    mode: MovementMode,
) -> Result<Vec<MovementHistory>> {
    movement.journal()?.history(owner.label(), mode)
}
