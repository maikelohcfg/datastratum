use super::{
    NativePair, Result,
    adapter::{DataType, NativeObjects, Relational, RowDisposition, Table},
    mapping::{self, Mapping},
    schema,
};
use datastratum_core::{
    DiagramObjectRef, MovementEngine, MovementReview, MovementStep, MovementTableAction,
    MovementTablePhase, MovementTableReceipt, MovementTableRequest, MovementTableReview,
    MovementWriteMode,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(super) struct Plan {
    pub source: Arc<dyn Relational>,
    pub destination: Arc<dyn Relational>,
    pub copies: Vec<Copy>,
    pub creates: schema::Plan,
}

pub(super) struct Copy {
    pub index: usize,
    pub from: Table,
    pub to: Table,
    pub mapping: Mapping,
    pub mode: MovementWriteMode,
    pub match_columns: Vec<String>,
}

pub(super) struct NativePlan {
    pub source: Arc<dyn NativeObjects>,
    pub destination: Arc<dyn NativeObjects>,
    pub objects: Vec<NativeCopy>,
}

pub(super) struct NativeCopy {
    pub index: usize,
    pub pair: NativePair,
    pub mode: MovementWriteMode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    physical: String,
    revision: String,
}

impl From<&Table> for Identity {
    fn from(table: &Table) -> Self {
        Self {
            physical: table.physical_identity.clone(),
            revision: table.revision.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Checkpoint {
    source: Option<Identity>,
    destination: Option<Identity>,
    #[serde(skip)]
    setup_revisions: [Option<String>; 2],
    pub manifest: Option<String>,
    pub processed: u64,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    match_columns: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct VerifiedPage {
    pub table: usize,
    pub start: u64,
    pub rows: Vec<RowDisposition>,
    pub proof: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct State {
    engines: (MovementEngine, MovementEngine),
    pub tables: Vec<Checkpoint>,
    pub in_flight: Option<usize>,
    pub creates_started: bool,
    #[serde(default)]
    resume_supported: bool,
}

impl State {
    pub fn setup_signatures(&self) -> Vec<[Option<String>; 2]> {
        let digest = |identity: &Identity| {
            let encoded = serde_json::to_vec(identity).expect("plain values serialize");
            format!("{:x}", Sha256::digest(encoded))
        };
        self.tables
            .iter()
            .map(|pair| {
                [
                    pair.setup_revisions[0]
                        .clone()
                        .or_else(|| pair.source.as_ref().map(digest)),
                    pair.setup_revisions[1]
                        .clone()
                        .or_else(|| pair.destination.as_ref().map(digest)),
                ]
            })
            .collect()
    }

    pub fn check_resume(&self, previous: &Self) -> Result<()> {
        if self.engines != previous.engines
            || self.tables.len() != previous.tables.len()
            || self
                .tables
                .iter()
                .zip(&previous.tables)
                .any(|(now, before)| {
                    now.source != before.source
                        || now.destination != before.destination
                        || now.match_columns != before.match_columns
                        || now
                            .source
                            .as_ref()
                            .is_some_and(|identity| identity.physical.is_empty())
                        || now
                            .destination
                            .as_ref()
                            .is_some_and(|identity| identity.physical.is_empty())
                })
        {
            return Err(
                "The current endpoints or table definitions differ from the saved transfer.".into(),
            );
        }
        if !previous.resume_supported || previous.in_flight.is_some() || previous.creates_started {
            return Err("The previous transfer has a write without a verified checkpoint. Inspect its receipt and the destination before reviewing another write.".into());
        }
        Ok(())
    }
}

pub(super) fn receipts(tables: &[MovementTableRequest]) -> Vec<MovementTableReceipt> {
    tables
        .iter()
        .map(|table| MovementTableReceipt {
            source: table.source.clone(),
            destination: table.destination.clone(),
            phase: if table.action == MovementTableAction::Skip {
                MovementTablePhase::Skipped
            } else {
                MovementTablePhase::Pending
            },
            rows_inserted: "0".into(),
            rows_updated: "0".into(),
            rows_skipped: "0".into(),
            rows_verified: "0".into(),
            message: if table.action == MovementTableAction::Skip {
                "Excluded from this transfer.".into()
            } else {
                "Waiting to transfer.".into()
            },
        })
        .collect()
}

pub(super) fn resumable(receipt: &[MovementTableReceipt], state: &State) -> bool {
    state.resume_supported
        && state.in_flight.is_none()
        && !state.creates_started
        && receipt.iter().any(|table| {
            !matches!(
                table.phase,
                MovementTablePhase::Verified | MovementTablePhase::Skipped
            )
        })
}

fn label(object: &DiagramObjectRef) -> String {
    if object.schema.is_empty() {
        object.name.clone()
    } else {
        format!("{}.{}", object.schema, object.name)
    }
}

fn destination_name(engine: MovementEngine, name: &DiagramObjectRef) -> DiagramObjectRef {
    if engine == MovementEngine::Postgres {
        name.clone()
    } else {
        DiagramObjectRef::new(name.schema.to_lowercase(), name.name.to_lowercase())
    }
}

fn order_copies(
    copies: Vec<Copy>,
    dependencies: &BTreeMap<DiagramObjectRef, Vec<DiagramObjectRef>>,
    engine: MovementEngine,
) -> Result<Vec<Copy>> {
    let mut ordered = Vec::with_capacity(copies.len());
    let mut pending = copies;
    while !pending.is_empty() {
        let next = pending.iter().position(|copy| {
            dependencies.get(&copy.to.object).is_none_or(|dependencies| {
                !pending.iter().any(|other| {
                    other.index != copy.index
                        && dependencies.contains(&destination_name(engine, &other.to.object))
                })
            })
        }).ok_or_else(|| "The selected destinations contain a foreign-key cycle. Transfer its tables separately with the required parent rows already present.".to_owned())?;
        ordered.push(pending.remove(next));
    }
    Ok(ordered)
}

pub(super) async fn review(
    source: Arc<dyn Relational>,
    destination: Arc<dyn Relational>,
    review: &mut MovementReview,
) -> Result<(Option<Plan>, State)> {
    let tables = review
        .request
        .tables
        .as_ref()
        .expect("validated table selection");
    let mut state = State {
        engines: (review.source.engine, review.destination.engine),
        tables: vec![Checkpoint::default(); tables.len()],
        in_flight: None,
        creates_started: false,
        resume_supported: true,
    };
    let mut results = Vec::with_capacity(tables.len());
    let mut copies = Vec::new();
    let mut schemas = BTreeMap::new();
    let mut targets = BTreeMap::new();
    let mut occupied = BTreeSet::new();
    let mut physical_targets = BTreeSet::new();
    if source
        .local_file_identity()
        .is_some_and(|file| destination.local_file_identity() == Some(file))
    {
        review.issues.push("Choose a different destination file. The source and destination resolve to the same native file.".into());
    }

    for (index, entry) in tables.iter().enumerate() {
        let mut result = MovementTableReview {
            table: entry.clone(),
            source_columns: vec![],
            destination_columns: vec![],
            mappings: vec![],
            match_columns: vec![],
            match_candidates: None,
            steps: vec![],
            issues: vec![],
        };
        if entry.action != MovementTableAction::Skip {
            inspect_pair(
                source.as_ref(),
                destination.as_ref(),
                index,
                &mut result,
                &mut state,
                &mut copies,
                &mut schemas,
                &mut targets,
            )
            .await;
            let target = entry.destination.as_ref().expect("validated destination");
            if !occupied.insert(destination_name(review.destination.engine, target)) {
                result
                    .issues
                    .push("Another selected table maps to the same destination name.".into());
            }
            if let Some(identity) = &state.tables[index].destination
                && !identity.physical.is_empty()
                && !physical_targets.insert(identity.physical.clone())
            {
                result
                    .issues
                    .push("Another selected table maps to the same physical destination.".into());
            }
        }
        results.push(result);
    }

    if review.source.engine == review.destination.engine {
        for (index, checkpoint) in state.tables.iter().enumerate() {
            if let Some(target) = &checkpoint.destination
                && !target.physical.is_empty()
                && state.tables.iter().any(|pair| {
                    pair.source
                        .as_ref()
                        .is_some_and(|source| source.physical == target.physical)
                })
            {
                results[index]
                    .issues
                    .push("This destination is also a selected physical source table.".into());
            }
        }
    }
    let creates = schema::plan_with_targets(
        review.source.engine,
        review.destination.engine,
        schemas,
        &targets,
        &mut review.issues,
    );
    for (definition, step) in creates.tables.iter().zip(&creates.create) {
        let Some(result) = results
            .iter_mut()
            .find(|result| result.table.source == definition.source.table.object)
        else {
            continue;
        };
        result.steps.push(step.clone());
        result.steps.extend(
            creates
                .finish
                .iter()
                .filter(|finish| finish.object == definition.destination)
                .map(|finish| finish.step.clone()),
        );
    }
    review.steps.extend(creates.conversions.iter().cloned());
    for result in &results {
        review.issues.extend(
            result
                .issues
                .iter()
                .map(|message| format!("{}. {message}", label(&result.table.source))),
        );
    }
    review.tables = Some(results);
    if !review.issues.is_empty() {
        return Ok((None, state));
    }
    let mut dependencies = BTreeMap::new();
    if copies.len() > 1 || (!copies.is_empty() && !creates.tables.is_empty()) {
        for copy in &copies {
            match destination.schema(&copy.to).await {
                Ok(schema) => {
                    for key in &schema.foreign_keys {
                        if creates.tables.iter().any(|table| {
                            destination_name(review.destination.engine, &table.destination)
                                == destination_name(review.destination.engine, &key.target)
                        }) {
                            review.issues.push(format!(
                                "Foreign key {} on {} refers to a table selected for creation. Run the transfers separately with the parent table first.",
                                key.name, label(&copy.to.object)
                            ));
                        }
                    }
                    dependencies.insert(
                        copy.to.object.clone(),
                        schema
                            .foreign_keys
                            .into_iter()
                            .map(|key| destination_name(review.destination.engine, &key.target))
                            .collect(),
                    );
                }
                Err(error) => review.issues.push(format!(
                    "Could not check foreign-key ordering for {}. {error}",
                    label(&copy.to.object)
                )),
            }
        }
    }
    let copies = match order_copies(copies, &dependencies, review.destination.engine) {
        Ok(copies) => copies,
        Err(error) => {
            review.issues.push(error);
            return Ok((None, state));
        }
    };
    Ok((
        Some(Plan {
            source,
            destination,
            copies,
            creates,
        }),
        state,
    ))
}

pub(super) async fn review_native(
    source: Arc<dyn NativeObjects>,
    destination: Arc<dyn NativeObjects>,
    review: &mut MovementReview,
) -> Result<(Option<NativePlan>, State)> {
    use MovementEngine::{Mongodb, Redis, Valkey};
    let engines = (review.source.engine, review.destination.engine);
    let tables = review
        .request
        .tables
        .as_ref()
        .expect("validated native selection");
    let mut objects = Vec::new();
    let mut results = Vec::with_capacity(tables.len());
    let mut occupied = BTreeSet::new();
    let mut physical_targets = BTreeSet::new();
    let mut state = State {
        engines,
        tables: vec![Checkpoint::default(); tables.len()],
        in_flight: None,
        creates_started: false,
        resume_supported: false,
    };
    if !matches!(
        engines,
        (Mongodb, Mongodb) | (Redis | Valkey, Redis | Valkey)
    ) {
        review
            .issues
            .push("There is no exact transfer between these native object types.".into());
        return Ok((None, state));
    }
    for (index, entry) in tables.iter().enumerate() {
        let mut result = MovementTableReview {
            table: entry.clone(),
            source_columns: vec![],
            destination_columns: vec![],
            mappings: vec![],
            match_columns: vec![],
            match_candidates: None,
            steps: vec![],
            issues: vec![],
        };
        if entry.action != MovementTableAction::Skip {
            match inspect_native(source.as_ref(), destination.as_ref(), &mut result).await {
                Ok(pair) => {
                    let identity = |object: &super::adapter::NativeObject| Identity {
                        physical: object.physical_identity.clone(),
                        revision: object.revision.clone(),
                    };
                    state.tables[index].source = Some(identity(&pair.from));
                    state.tables[index].destination = pair.existing.as_ref().map(identity);
                    if !occupied.insert(pair.to.clone())
                        || pair.existing.as_ref().is_some_and(|object| {
                            !physical_targets.insert(object.physical_identity.clone())
                        })
                    {
                        result.issues.push(
                            "Another selected object maps to the same native destination.".into(),
                        );
                    }
                    objects.push(NativeCopy {
                        index,
                        pair,
                        mode: entry.write_mode,
                    });
                }
                Err(error) => result.issues.push(error),
            }
        }
        results.push(result);
    }
    for result in &mut results {
        if let Some(destination) = result.table.destination.as_ref()
            && objects
                .iter()
                .find(|object| &object.pair.to == destination)
                .and_then(|object| object.pair.existing.as_ref())
                .is_some_and(|target| {
                    objects.iter().any(|object| {
                        super::adapter::same_physical_identity(
                            &object.pair.from.physical_identity,
                            &target.physical_identity,
                        )
                    })
                })
        {
            result
                .issues
                .push("This destination is also a selected physical source object.".into());
        }
        review.issues.extend(
            result
                .issues
                .iter()
                .map(|message| format!("{}. {message}", label(&result.table.source))),
        );
    }
    review.tables = Some(results);
    review.steps.push(MovementStep {
        description: "This native transfer retains its receipt. A new review is required after interruption because its source cannot be revalidated at a verified checkpoint.".into(),
        statement: None,
    });
    Ok((
        Some(NativePlan {
            source,
            destination,
            objects,
        }),
        state,
    ))
}

async fn inspect_native(
    source: &dyn NativeObjects,
    destination: &dyn NativeObjects,
    result: &mut MovementTableReview,
) -> Result<NativePair> {
    use MovementEngine::{Mongodb, Redis, Valkey};
    let entry = &result.table;
    if entry.mappings.is_some() || entry.match_columns.is_some() {
        return Err(
            "Native documents and keys retain their original identifiers and values.".into(),
        );
    }
    let from = source
        .inspect(&entry.source)
        .await?
        .ok_or_else(|| "The selected source object is no longer available.".to_owned())?;
    let to = entry
        .destination
        .clone()
        .expect("validated native destination");
    let existing = destination.inspect(&to).await?;
    let mut schema = None;
    let mut steps = 0;
    if entry.action == MovementTableAction::Create {
        if matches!(destination.endpoint().engine, Redis | Valkey) {
            return Err(
                "Redis and Valkey do not create a schema or logical keyspace for a transfer."
                    .into(),
            );
        }
        if existing.is_some() {
            return Err(
                "This destination already exists. Choose Copy or select an unused name.".into(),
            );
        }
        destination.check_schema_destination(&to).await?;
        let definition = source.schema(&from).await?;
        if definition.object != from {
            return Err("The native source definition changed after review.".into());
        }
        result.issues.extend(definition.issues.iter().cloned());
        let creation = destination.plan_schema(&definition, &to)?;
        steps = creation.len() as u32;
        result.steps.extend(creation);
        schema = Some(definition);
    } else {
        let target = existing
            .as_ref()
            .ok_or_else(|| "The native destination is unavailable.".to_owned())?;
        if entry.write_mode != MovementWriteMode::Append
            && let Some(reason) = destination.keyed_write_blocker(target, entry.write_mode)
        {
            return Err(reason);
        }
    }
    let key = if source.endpoint().engine == Mongodb {
        "_id"
    } else {
        "native key"
    };
    result.match_columns.push(key.into());
    let description = match (source.endpoint().engine, entry.write_mode) {
        (Mongodb, MovementWriteMode::Upsert) => {
            "Insert new documents. For matching _id values, set the source document's top-level fields and retain destination-only top-level fields."
        }
        (Mongodb, MovementWriteMode::UpdateOnly) => {
            "Set the source document's top-level fields for matching _id values and retain destination-only top-level fields. Skip missing documents."
        }
        (Redis | Valkey, MovementWriteMode::Upsert) => {
            "Insert missing keys. Replace the entire value and absolute expiry for existing keys."
        }
        (Redis | Valkey, MovementWriteMode::UpdateOnly) => {
            "Replace the entire value and absolute expiry for existing keys. Skip missing keys."
        }
        (Mongodb, MovementWriteMode::InsertMissing) => {
            "Insert documents with absent _id values. Skip existing documents."
        }
        (Redis | Valkey, MovementWriteMode::InsertMissing) => {
            "Insert missing keys with their source values and absolute expiry. Skip existing keys."
        }
        (Mongodb, MovementWriteMode::Append) => {
            "Insert every source document. A matching _id is a write conflict."
        }
        (Redis | Valkey, MovementWriteMode::Append) => {
            "Insert every source key, preserving its source value and absolute expiry. An occupied key is a write conflict."
        }
        _ => return Err("No reviewed native write mode is available for this engine.".into()),
    };
    result.steps.push(MovementStep {
        description: description.into(),
        statement: None,
    });
    Ok(NativePair {
        from,
        to,
        existing,
        schema,
        steps,
    })
}

#[allow(clippy::too_many_arguments)]
async fn inspect_pair(
    source: &dyn Relational,
    destination: &dyn Relational,
    index: usize,
    result: &mut MovementTableReview,
    state: &mut State,
    copies: &mut Vec<Copy>,
    schemas: &mut BTreeMap<DiagramObjectRef, super::adapter::Schema>,
    targets: &mut BTreeMap<DiagramObjectRef, DiagramObjectRef>,
) {
    let entry = &result.table;
    let issues = &mut result.issues;
    let target = entry.destination.as_ref().expect("validated destination");
    let from = match super::table(source, &entry.source).await {
        Ok(table) => table,
        Err(error) => {
            issues.push(error);
            return;
        }
    };
    state.tables[index].source = Some((&from).into());
    state.tables[index].setup_revisions[0].clone_from(&from.setup_revision);
    result.source_columns = from
        .columns
        .iter()
        .map(super::adapter::Column::info)
        .collect();
    let existing = match destination.inspect(target).await {
        Ok(table) => table,
        Err(error) => {
            issues.push(error);
            return;
        }
    };
    if entry.action == MovementTableAction::Create {
        if existing.is_some() {
            issues.push(
                "This destination already exists. Choose Copy or choose an unused name.".into(),
            );
        }
        if !destination.can_apply_schema() {
            issues.push("This destination cannot create a reviewed table definition.".into());
        }
        match source.schema(&from).await {
            Ok(definition) => {
                result
                    .match_columns
                    .clone_from(&definition.table.primary_key);
                schemas.insert(entry.source.clone(), definition);
                targets.insert(entry.source.clone(), target.clone());
            }
            Err(error) => issues.push(error),
        }
        return;
    }
    let Some(to) = existing else {
        issues.push(
            "The destination table does not exist. Remap it, choose Create, or skip this source."
                .into(),
        );
        return;
    };
    state.tables[index].destination = Some((&to).into());
    state.tables[index].setup_revisions[1].clone_from(&to.setup_revision);
    result.destination_columns = to
        .columns
        .iter()
        .map(super::adapter::Column::info)
        .collect();
    if entry.write_mode == MovementWriteMode::Append {
        result.match_columns.clone_from(&to.primary_key);
        if entry
            .match_columns
            .as_ref()
            .is_some_and(|columns| columns != &to.primary_key)
        {
            issues.push("Strict append verifies through the destination primary key.".into());
        }
    } else {
        let mut seen = BTreeSet::new();
        let candidates: Vec<_> = std::iter::once(&to.primary_key)
            .chain(&to.unique_keys)
            .filter(|key| exact_equality(&to, key) && seen.insert(*key))
            .cloned()
            .collect();
        if let Some(key) = &entry.match_columns {
            if !candidates.contains(key) {
                issues.push("The selected match columns are not a verified non-null unique key with exact destination equality.".into());
            }
            result.match_columns.clone_from(key);
        } else if let Some(key) = candidates.first() {
            result.match_columns.clone_from(key);
        } else {
            issues.push("No supported match key was found. Choose a verified non-null destination key made of integer, Boolean, text or native UUID columns.".into());
        }
        result.match_candidates = Some(candidates);
        if !result.match_columns.is_empty()
            && let Some(reason) =
                destination.keyed_write_blocker(&to, &result.match_columns, entry.write_mode)
        {
            issues.push(reason);
        }
    }
    let mapping = mapping::review_for_mode(
        &from,
        &to,
        entry.mappings.as_deref(),
        entry.write_mode,
        &result.match_columns,
        &mut result.mappings,
        issues,
    );
    state.tables[index]
        .match_columns
        .clone_from(&result.match_columns);
    if entry.write_mode != MovementWriteMode::Append
        && to.has_text_key(&result.match_columns)
        && let Some(description) = destination.text_key_check_description()
    {
        result.steps.push(MovementStep {
            description: description.into(),
            statement: None,
        });
    }
    result.steps.push(MovementStep {
        description: match entry.write_mode {
            MovementWriteMode::Append => {
                "Insert every source row. Any conflicting row rolls back its write batch."
            }
            MovementWriteMode::InsertMissing => "Insert missing match keys. Skip existing keys.",
            MovementWriteMode::Upsert => {
                "Insert missing match keys and update mapped non-key values for existing keys."
            }
            MovementWriteMode::UpdateOnly => {
                "Update mapped non-key values for existing match keys. Skip missing keys."
            }
        }
        .into(),
        statement: None,
    });
    copies.push(Copy {
        index,
        from,
        to,
        mapping,
        mode: entry.write_mode,
        match_columns: result.match_columns.clone(),
    });
}

fn exact_equality(table: &Table, key: &[String]) -> bool {
    !key.is_empty()
        && key.iter().all(|name| {
            table
                .columns
                .iter()
                .find(|column| &column.name == name)
                .is_some_and(|column| {
                    !column.nullable
                        && matches!(
                            column.data_type,
                            DataType::Integer { .. }
                                | DataType::Boolean
                                | DataType::Text { .. }
                                | DataType::Utf16Text { .. }
                                | DataType::Uuid
                        )
                })
        })
}
