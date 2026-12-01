//! Review-only generation from verified format-1 PostgreSQL comparisons.
mod grammar;
mod verification;
pub use verification::{MigrationVerification, VerificationSection, VerifiedObject, VerifiedState};

use super::{Comparison, by_name, shared_ranks};
use datastratum_core::{
    ComparisonClass as Class, ComparisonKind as Kind, ComparisonObject, ComparisonObservation,
    MigrationOmission, MigrationStep, MigrationStepKind as Step, SnapshotColumn, SnapshotCoverage,
    SnapshotTable,
};
use grammar::{Int, index_column, quoted, reviewable_identifier};
use std::collections::{BTreeMap, BTreeSet};

pub struct MigrationPlan {
    pub steps: Vec<MigrationStep>,
    pub omissions: Vec<MigrationOmission>,
    pub sql: String,
}

const HIDDEN_NAME: &str = "An identifier contains a control, formatting or separator character that prevents reliable review of its exact SQL spelling.";
const EXCLUSIVE: &str =
    "ACCESS EXCLUSIVE · Concurrent reads and writes wait until the transaction ends.";
const COMMON_CHECK: &str = "Confirm the live target identity, object kind, inheritance, dependencies and write privileges before execution.";

fn column_object(table: &str, name: &str) -> ComparisonObject {
    ComparisonObject {
        table: table.into(),
        kind: Kind::Column,
        name: name.into(),
    }
}

fn step(
    kind: Step,
    object: &ComparisonObject,
    sql: String,
    effect: String,
    lock: &str,
    preconditions: [String; 2],
) -> MigrationStep {
    MigrationStep {
        number: 0,
        kind,
        object: object.clone(),
        depends_on: vec![],
        sql,
        effect,
        lock: lock.into(),
        preconditions: preconditions
            .into_iter()
            .chain([COMMON_CHECK.into()])
            .collect(),
    }
}

fn omission(obs: &ComparisonObservation, reason: &str) -> MigrationOmission {
    MigrationOmission {
        observation: obs.clone(),
        key_kind: None,
        reason: reason.into(),
    }
}

#[derive(Default)]
struct Builder {
    columns: Vec<MigrationStep>,
    indexes: Vec<MigrationStep>,
    defaults: Vec<MigrationStep>,
    omitted: Vec<MigrationOmission>,
}

struct TablePair<'a> {
    schema: &'a str,
    source: &'a SnapshotTable,
    target: &'a SnapshotTable,
    qualified: String,
    source_cols: BTreeMap<&'a str, &'a SnapshotColumn>,
    target_cols: BTreeMap<&'a str, &'a SnapshotColumn>,
    source_indexes: BTreeMap<&'a str, &'a datastratum_core::SnapshotIndex>,
    source_ranks: BTreeMap<&'a str, usize>,
    target_ranks: BTreeMap<&'a str, usize>,
    added: BTreeMap<&'a str, u32>,
}

impl<'a> TablePair<'a> {
    fn new(schema: &'a str, source: &'a SnapshotTable, target: &'a SnapshotTable) -> Self {
        let source_cols = by_name(&source.columns, |c| &c.name);
        let target_cols = by_name(&target.columns, |c| &c.name);
        Self {
            schema,
            source,
            target,
            qualified: format!("{}.{}", quoted(schema), quoted(&source.name)),
            source_indexes: by_name(&source.indexes, |i| &i.name),
            source_ranks: shared_ranks(&source.columns, &target_cols),
            target_ranks: shared_ranks(&target.columns, &source_cols),
            source_cols,
            target_cols,
            added: BTreeMap::new(),
        }
    }

    fn append_columns(&mut self, builder: &mut Builder) {
        // A target-only trailing column can stay. Of the reference columns, only a
        // suffix after the last shared one can be reproduced by ADD COLUMN.
        let first = self
            .source
            .columns
            .iter()
            .rposition(|c| self.target_cols.contains_key(c.name.as_str()))
            .map_or(0, |i| i + 1);
        let mut previous = None;
        for c in &self.source.columns[first..] {
            let Some(ty) = Int::from_native(&c.native_type) else {
                break;
            };
            if !c.nullable || c.default_expression.is_some() || !reviewable_identifier(&c.name) {
                break;
            }
            let name = quoted(&c.name);
            let mut proposal = step(
                Step::AddColumn,
                &column_object(&self.source.name, &c.name),
                format!("ALTER TABLE ONLY {}\n  ADD COLUMN {name} {};", self.qualified, ty.sql()),
                format!("Adds a nullable {} column. Existing rows read NULL in this column.", c.native_type),
                EXCLUSIVE,
                [
                    "The target has the same captured table and a free column name.".into(),
                    "The source column permits NULL, has the captured built-in integer type and no default, and can be appended in the reviewed order.".into(),
                ],
            );
            proposal.number = builder.columns.len() as u32 + 1;
            proposal.depends_on.extend(previous);
            previous = Some(proposal.number);
            self.added.insert(&c.name, proposal.number);
            builder.columns.push(proposal);
        }
    }

    fn default(&self, obj: &ComparisonObject) -> Result<MigrationStep, &'static str> {
        let r = self.source_cols[obj.name.as_str()];
        let t = self.target_cols[obj.name.as_str()];
        let ty = Int::from_native(&r.native_type)
            .ok_or("Only defaults of built-in integer columns are supported.")?;
        if r.native_type != t.native_type
            || r.nullable != t.nullable
            || self.source_ranks[r.name.as_str()] != self.target_ranks[r.name.as_str()]
            || r.default_expression == t.default_expression
        {
            return Err("The existing columns also differ in type, nullability or relative order.");
        }
        let new = r
            .default_expression
            .as_deref()
            .and_then(|expr| ty.literal(expr))
            .ok_or(
                "The reference default is outside the supported integer literal forms or range.",
            )?;
        let old = match t.default_expression.as_deref() {
            Some(expr) => ty.literal(expr).ok_or(
                "The target default or generation clause requires a separate replacement decision.",
            )?,
            None => "none".into(),
        };
        Ok(step(
            Step::SetDefault,
            obj,
            format!(
                "ALTER TABLE ONLY {}\n  ALTER COLUMN {} SET DEFAULT {new};",
                self.qualified,
                quoted(&obj.name)
            ),
            format!(
                "Changes the default from {old} to {new} for future inserts. Existing rows keep their current values."
            ),
            EXCLUSIVE,
            [
                format!(
                    "The target column is a plain {} with captured default {old}.",
                    t.native_type
                ),
                format!("The reference default is the representable integer literal {new}."),
            ],
        ))
    }

    fn index(
        &self,
        obj: &ComparisonObject,
        taken: &BTreeSet<&str>,
    ) -> Result<MigrationStep, &'static str> {
        if taken.contains(obj.name.as_str()) {
            return Err(
                "The proposed index name already belongs to a captured relation in the target schema.",
            );
        }
        let raw = &self.source_indexes[obj.name.as_str()].definition;
        let col = index_column(self.schema, &self.target.name, &obj.name, raw).ok_or(
            "The index is outside the supported plain, single-column, non-unique B-tree forms.",
        )?;
        if !reviewable_identifier(&col) {
            return Err(HIDDEN_NAME);
        }
        let ty = self
            .source_cols
            .get(col.as_str())
            .and_then(|c| Int::from_native(&c.native_type))
            .ok_or("The indexed source column is outside the supported built-in integer types.")?;
        let dependency = self.added.get(col.as_str()).copied();
        if dependency.is_none()
            && self
                .target_cols
                .get(col.as_str())
                .and_then(|c| Int::from_native(&c.native_type))
                != Some(ty)
        {
            return Err(
                "The indexed column has no compatible target column or accepted creation step.",
            );
        }
        let precondition = if let Some(n) = dependency {
            format!(
                "Step {n} creates {} with the captured integer type.",
                quoted(&col)
            )
        } else {
            format!(
                "The target column {} has the captured integer type.",
                quoted(&col)
            )
        };
        let lock = if !self.added.is_empty() {
            "SHARE · The index build blocks writes. Earlier column additions retain ACCESS EXCLUSIVE on this table through commit."
        } else {
            "SHARE · The index build blocks writes until the transaction ends."
        };
        let mut proposal = step(
            Step::CreateIndex,
            obj,
            format!(
                "CREATE INDEX {}\n  ON {} USING btree ({});",
                quoted(&obj.name), self.qualified, quoted(&col)
            ),
            "Builds a non-unique B-tree. PostgreSQL scans the target table.".into(),
            lock,
            [
                precondition,
                "Verify the index name is free among all target relations and the source is a valid standalone, single-column B-tree with default ordering and options.".into(),
            ],
        );
        proposal.depends_on.extend(dependency);
        Ok(proposal)
    }
}

fn omitted_reason(obs: &ComparisonObservation) -> &'static str {
    match (obs.classification, obs.object.kind) {
        (Class::ReferenceOnly, Kind::Column) => {
            "This column or a preceding required column cannot be appended in the reference order as a plain nullable built-in integer without a default."
        }
        (Class::ReferenceOnly, Kind::Table) => {
            "Recreating a table requires additional constraints, ownership and privilege metadata beyond format 1."
        }
        (Class::TargetOnly, Kind::Table) => {
            "Dropping the target table could discard rows and affect dependencies outside the captured schema."
        }
        (Class::TargetOnly, Kind::Column) => {
            "Dropping the target column could discard stored values. The captures cannot establish whether it was renamed."
        }
        (Class::Changed, Kind::Index) => {
            "The named index has different native definitions. Replacing it requires a separate build and retirement decision."
        }
        (_, Kind::Key) => {
            "Changing a key can affect existing rows and future writes and requires separate constraint validation."
        }
        (_, Kind::Index) => {
            "Removing or replacing an existing target index requires a separate decision."
        }
        _ => "This difference is outside the supported migration operations.",
    }
}

impl Comparison {
    pub fn uncertain_count(&self) -> u32 {
        self.counts.uncertain
    }
    pub fn planning_limited(&self) -> bool {
        self.reference.coverage == SnapshotCoverage::Limited
            || self.target.coverage == SnapshotCoverage::Limited
            || self.counts.uncertain != 0
    }
    pub fn migration_plan(&self) -> Option<MigrationPlan> {
        if self.planning_limited() {
            return None;
        }
        let mut builder = Builder::default();
        let source = by_name(&self.reference.tables, |t| &t.name);
        let target = by_name(&self.target.tables, |t| &t.name);
        let taken = self
            .target
            .tables
            .iter()
            .flat_map(|t| {
                std::iter::once(t.name.as_str()).chain(t.indexes.iter().map(|i| i.name.as_str()))
            })
            .collect();
        for group in self
            .observations
            .chunk_by(|a, b| a.object.table == b.object.table)
        {
            let name = group[0].object.table.as_str();
            let (Some(r), Some(t)) = (source.get(name), target.get(name)) else {
                builder
                    .omitted
                    .extend(group.iter().map(|o| omission(o, omitted_reason(o))));
                continue;
            };
            let mut pair = TablePair::new(&self.reference.schema, r, t);
            let scope_reviewable =
                reviewable_identifier(&self.reference.schema) && reviewable_identifier(name);
            if scope_reviewable {
                pair.append_columns(&mut builder);
            }
            let ref_keys = by_name(&r.keys, |k| &k.name);
            let target_keys = by_name(&t.keys, |k| &k.name);
            for obs in group {
                let obj = &obs.object;
                let result = match (obs.classification, obj.kind) {
                    _ if !scope_reviewable || !reviewable_identifier(&obj.name) => Err(HIDDEN_NAME),
                    (Class::ReferenceOnly, Kind::Column)
                        if pair.added.contains_key(obj.name.as_str()) =>
                    {
                        continue;
                    }
                    (Class::ReferenceOnly, Kind::Index) => {
                        pair.index(obj, &taken).map(|s| builder.indexes.push(s))
                    }
                    (Class::Changed, Kind::Column) => {
                        pair.default(obj).map(|s| builder.defaults.push(s))
                    }
                    _ => Err(omitted_reason(obs)),
                };
                if let Err(reason) = result {
                    let mut item = omission(obs, reason);
                    if obj.kind == Kind::Key && obs.classification != Class::Uncertain {
                        let a = ref_keys.get(obj.name.as_str()).map(|k| k.kind);
                        let b = target_keys.get(obj.name.as_str()).map(|k| k.kind);
                        if a.is_none() || b.is_none() || a == b {
                            item.key_kind = a.or(b);
                        }
                    }
                    builder.omitted.push(item);
                }
            }
        }
        let mut steps = builder.columns;
        steps.extend(builder.indexes);
        steps.extend(builder.defaults);
        for (index, s) in steps.iter_mut().enumerate() {
            s.number = index as u32 + 1;
        }
        let mut sql = String::new();
        if !steps.is_empty() {
            sql.push_str("BEGIN;\n\n");
            for step in &steps {
                sql.push_str(&step.sql);
                sql.push_str("\n\n");
            }
            sql.push_str("COMMIT;");
        }
        builder
            .omitted
            .sort_by_key(|o| match o.observation.classification {
                Class::Changed => 0,
                Class::TargetOnly => 1,
                _ => 2,
            });
        Some(MigrationPlan {
            steps,
            omissions: builder.omitted,
            sql,
        })
    }
}

#[cfg(test)]
mod tests;
