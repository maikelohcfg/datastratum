//! Review-only generation from verified format-1 PostgreSQL comparisons.
//! The plan changes the target capture to match the reference capture.
mod grammar;
mod verification;
pub use verification::{
    MigrationVerification, ObservedTransaction, VerificationSection, VerifiedObject, VerifiedState,
};

use super::{Comparison, by_name, shared_ranks};
use datastratum_core::{
    ComparisonClass as Class, ComparisonKind as Kind, ComparisonObject, ComparisonObservation,
    MigrationBlocking as Blocking, MigrationDataAccess as Data, MigrationOmission, MigrationRisk,
    MigrationStep, MigrationStepKind as Step, SnapshotColumn, SnapshotCoverage, SnapshotIndex,
    SnapshotKey, SnapshotKeyKind, SnapshotTable,
};
use grammar::{
    CheckDefinition, IndexDefinition, Scalar, quoted, replacement_name, reviewable_identifier,
};
use std::collections::{BTreeMap, BTreeSet};

/// Whether a live CHECK definition, read inside the validation transaction, is
/// still the reviewed constraint and still NOT VALID. `reviewed` is a
/// `ValidateCheck` step's definition. Both sides go through the planner's CHECK
/// grammar round-trip, and anything it refuses never matches.
pub fn pending_validation_matches(reviewed: &str, live: &str) -> bool {
    match (
        CheckDefinition::parse(reviewed),
        CheckDefinition::parse(live),
    ) {
        (Some(reviewed), Some(live)) => {
            !reviewed.not_valid && live.not_valid && reviewed.same_expression(&live)
        }
        _ => false,
    }
}

pub struct MigrationPlan {
    pub steps: Vec<MigrationStep>,
    pub omissions: Vec<MigrationOmission>,
    pub sql: String,
}

const HIDDEN_NAME: &str = "An identifier contains a control, formatting or separator character that prevents reliable review of its exact SQL spelling.";
const COMMON_CHECK: &str = "Confirm the live target identity, object kind, inheritance, dependencies and write privileges before execution.";
const KEY_INDEX: &str = "This index enforces a primary key or other constraint. Its key is listed separately and needs a separate decision.";
const REPLICA_IDENTITY: &str = "This index is the table's replica identity (REPLICA IDENTITY USING INDEX). Dropping or replacing it would leave logical replication and logical decoding without the old row identity for updates and deletes, so it needs a separate decision.";

/// Planned statements run in this order. Objects that refer to a column are
/// dropped before it, and new columns exist before indexes and constraints use them.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    DropCheck,
    DropIndex,
    DropColumn,
    AddColumn,
    Default,
    Index,
    AddCheck,
    Validate,
}

struct Proposal {
    group: Group,
    step: MigrationStep,
    after: Vec<usize>,
}

#[derive(Default)]
struct Builder {
    proposals: Vec<Proposal>,
    omitted: Vec<MigrationOmission>,
}
impl Builder {
    fn push(&mut self, group: Group, step: MigrationStep, after: Vec<usize>) -> usize {
        self.proposals.push(Proposal { group, step, after });
        self.proposals.len() - 1
    }
}

fn step(
    kind: Step,
    object: &ComparisonObject,
    sql: String,
    effect: String,
    preconditions: Vec<String>,
) -> MigrationStep {
    MigrationStep {
        number: 0,
        kind,
        object: object.clone(),
        depends_on: vec![],
        sql,
        effect,
        lock: String::new(),
        preconditions: preconditions
            .into_iter()
            .chain([COMMON_CHECK.into()])
            .collect(),
        risk: MigrationRisk {
            blocking: Blocking::ReadsAndWrites,
            data: Data::None,
            destructive: false,
        },
        transaction: 1,
        definition: None,
    }
}

fn omission(obs: &ComparisonObservation, reason: &str) -> MigrationOmission {
    MigrationOmission {
        observation: obs.clone(),
        key_kind: None,
        reason: reason.into(),
    }
}

fn lock_mode(kind: Step) -> Blocking {
    match kind {
        Step::CreateIndex | Step::BuildReplacementIndex => Blocking::Writes,
        Step::ValidateCheck => Blocking::SchemaChanges,
        _ => Blocking::ReadsAndWrites,
    }
}
fn lock_text(own: Blocking, held: Blocking) -> String {
    let mut text = match held {
        Blocking::ReadsAndWrites => "ACCESS EXCLUSIVE · Concurrent reads and writes on this table wait until the transaction ends.",
        Blocking::Writes => "SHARE · Concurrent writes on this table wait until the transaction ends. Reads continue.",
        Blocking::SchemaChanges => "SHARE UPDATE EXCLUSIVE · Reads and writes continue. Other schema changes and VACUUM on this table wait until the validation commits.",
    }
    .to_owned();
    if own < held {
        text.push_str(" Another step in this transaction requires this stronger lock, which the transaction takes before its first statement.");
    }
    text
}

struct TablePair<'a> {
    schema: &'a str,
    source: &'a SnapshotTable,
    target: &'a SnapshotTable,
    qualified: String,
    source_cols: BTreeMap<&'a str, &'a SnapshotColumn>,
    target_cols: BTreeMap<&'a str, &'a SnapshotColumn>,
    source_indexes: BTreeMap<&'a str, &'a SnapshotIndex>,
    source_keys: BTreeMap<&'a str, &'a SnapshotKey>,
    target_keys: BTreeMap<&'a str, &'a SnapshotKey>,
    source_ranks: BTreeMap<&'a str, usize>,
    target_ranks: BTreeMap<&'a str, usize>,
    /// Reference column name to the proposal that appends it.
    added: BTreeMap<&'a str, usize>,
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
            source_keys: by_name(&source.keys, |k| &k.name),
            target_keys: by_name(&target.keys, |k| &k.name),
            source_ranks: shared_ranks(&source.columns, &target_cols),
            target_ranks: shared_ranks(&target.columns, &source_cols),
            source_cols,
            target_cols,
            added: BTreeMap::new(),
        }
    }

    fn object(&self, kind: Kind, name: &str) -> ComparisonObject {
        ComparisonObject {
            table: self.source.name.clone(),
            kind,
            name: name.into(),
        }
    }

    fn append_columns(&mut self, builder: &mut Builder) {
        // A target-only trailing column is handled separately. Of the reference
        // columns, only a suffix after the last shared one can be reproduced by ADD COLUMN.
        let first = self
            .source
            .columns
            .iter()
            .rposition(|c| self.target_cols.contains_key(c.name.as_str()))
            .map_or(0, |i| i + 1);
        let mut previous = None;
        for c in &self.source.columns[first..] {
            let Some(ty) = Scalar::from_native(&c.native_type) else {
                break;
            };
            if !reviewable_identifier(&c.name) {
                break;
            }
            let default = match c.default_expression.as_deref() {
                None => None,
                Some(expr) => match ty.literal(expr) {
                    Some(literal) => Some(literal),
                    None => break,
                },
            };
            // NOT NULL is reproduced only with a constant default. PostgreSQL then
            // records the value once instead of rewriting or failing on existing rows.
            if !c.nullable && default.is_none() {
                break;
            }
            let name = quoted(&c.name);
            let mut sql = format!(
                "ALTER TABLE ONLY {}\n  ADD COLUMN {name} {}",
                self.qualified,
                ty.sql()
            );
            if let Some(d) = &default {
                sql.push_str(" DEFAULT ");
                sql.push_str(d);
            }
            if !c.nullable {
                sql.push_str(" NOT NULL");
            }
            sql.push(';');
            let effect = match (&default, c.nullable) {
                (None, _) => format!(
                    "Adds a nullable {} column. Existing rows read NULL in this column.",
                    c.native_type
                ),
                (Some(d), nullable) => format!(
                    "Adds a {}{} column with the constant default {d}. PostgreSQL records the constant once, so existing rows read it without a table rewrite.",
                    if nullable { "nullable " } else { "NOT NULL " },
                    c.native_type
                ),
            };
            let proposal = step(
                Step::AddColumn,
                &self.object(Kind::Column, &c.name),
                sql,
                effect,
                vec![
                    "The target has the same captured table and a free column name.".into(),
                    "The source column has a supported built-in type, its nullability and either no default or a constant default, and can be appended in the reviewed order.".into(),
                ],
            );
            let id = builder.push(Group::AddColumn, proposal, previous.into_iter().collect());
            previous = Some(id);
            self.added.insert(&c.name, id);
        }
    }

    fn default(
        &self,
        obj: &ComparisonObject,
    ) -> Result<(Group, MigrationStep, Vec<usize>), &'static str> {
        let r = self.source_cols[obj.name.as_str()];
        let t = self.target_cols[obj.name.as_str()];
        let ty = Scalar::from_native(&r.native_type)
            .ok_or("Only defaults of the supported built-in scalar types are planned.")?;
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
            .map(|expr| {
                ty.literal(expr).ok_or(
                    "The reference default is outside the supported constant literal forms or range.",
                )
            })
            .transpose()?;
        let old = match t.default_expression.as_deref() {
            Some(expr) => ty.literal(expr).ok_or(
                "The target default or generation clause requires a separate replacement decision.",
            )?,
            None => "none".into(),
        };
        let column = quoted(&obj.name);
        let (kind, sql, effect) = match &new {
            Some(new) => (
                Step::SetDefault,
                format!(
                    "ALTER TABLE ONLY {}\n  ALTER COLUMN {column} SET DEFAULT {new};",
                    self.qualified
                ),
                format!(
                    "Changes the default from {old} to {new} for future inserts. Existing rows keep their current values."
                ),
            ),
            None => (
                Step::DropDefault,
                format!(
                    "ALTER TABLE ONLY {}\n  ALTER COLUMN {column} DROP DEFAULT;",
                    self.qualified
                ),
                format!(
                    "Removes the default {old}. Future inserts that omit this column store NULL. Existing rows keep their current values."
                ),
            ),
        };
        let proposal = step(
            kind,
            obj,
            sql,
            effect,
            vec![
                format!(
                    "The target column is a plain {} with captured default {old}.",
                    t.native_type
                ),
                match new {
                    Some(new) => format!("The reference default is the constant literal {new}."),
                    None => "The reference column has no default.".into(),
                },
            ],
        );
        Ok((Group::Default, proposal, vec![]))
    }

    /// Every referenced column must exist on the target with the reference type,
    /// or be appended by an accepted step that this one then depends on.
    fn columns_ready(&self, names: &[&str]) -> Option<Vec<usize>> {
        let mut after = Vec::new();
        for name in names {
            if !reviewable_identifier(name) {
                return None;
            }
            let source = self.source_cols.get(name)?;
            if let Some(id) = self.added.get(name) {
                after.push(*id);
            } else if self.target_cols.get(name)?.native_type != source.native_type {
                return None;
            }
        }
        Some(after)
    }

    fn index_definition(&self, name: &str) -> Result<(IndexDefinition, Vec<usize>), &'static str> {
        if self.source_keys.contains_key(name) {
            return Err(KEY_INDEX);
        }
        let raw = &self.source_indexes[name].definition;
        let def = IndexDefinition::parse(self.schema, &self.target.name, name, raw).ok_or(
            "The index is outside the supported B-tree forms: plain columns with optional UNIQUE, per-column direction and NULLS placement.",
        )?;
        let names: Vec<_> = def.keys.iter().map(|k| k.column.as_str()).collect();
        if names.iter().any(|n| !reviewable_identifier(n)) {
            return Err(HIDDEN_NAME);
        }
        let after = self.columns_ready(&names).ok_or(
            "An indexed column has no compatible target column or accepted creation step.",
        )?;
        Ok((def, after))
    }

    /// The target index may be dropped or replaced by itself: no constraint
    /// uses it and it is not the table's replica identity.
    fn removable(&self, name: &str) -> Result<(), &'static str> {
        if self.target_keys.contains_key(name) {
            return Err(KEY_INDEX);
        }
        let index = self.target.indexes.iter().find(|i| i.name == name);
        if index.is_some_and(|i| i.replica_identity == Some(true)) {
            return Err(REPLICA_IDENTITY);
        }
        Ok(())
    }

    fn index_effect(def: &IndexDefinition) -> String {
        if def.unique {
            "Builds a unique B-tree. PostgreSQL scans the target table and rolls back the transaction if existing rows contain duplicate keys.".into()
        } else {
            "Builds a B-tree. PostgreSQL scans the target table.".into()
        }
    }

    fn create_index(
        &self,
        builder: &mut Builder,
        obj: &ComparisonObject,
        taken: &mut BTreeSet<String>,
    ) -> Result<(), &'static str> {
        if taken.contains(obj.name.as_str()) {
            return Err(
                "The proposed index name already belongs to a captured relation in the target schema.",
            );
        }
        let (def, after) = self.index_definition(&obj.name)?;
        let proposal = step(
            Step::CreateIndex,
            obj,
            def.sql(&obj.name, &self.qualified),
            Self::index_effect(&def),
            vec![
                "Each indexed target column has the reference type or is created by an earlier step.".into(),
                "Verify the index name is free among all target relations and the reference is a valid standalone B-tree with default operator classes and collations.".into(),
            ],
        );
        taken.insert(obj.name.clone());
        builder.push(Group::Index, proposal, after);
        Ok(())
    }

    fn replace_index(
        &self,
        builder: &mut Builder,
        obj: &ComparisonObject,
        taken: &mut BTreeSet<String>,
    ) -> Result<(), &'static str> {
        self.removable(&obj.name)?;
        let (def, after) = self.index_definition(&obj.name)?;
        let temporary = replacement_name(&obj.name);
        if temporary == obj.name || taken.contains(&temporary) || !reviewable_identifier(&temporary)
        {
            return Err(
                "The temporary replacement index name already belongs to a captured relation in the target schema.",
            );
        }
        let index = format!("{}.{}", quoted(self.schema), quoted(&obj.name));
        let build = step(
            Step::BuildReplacementIndex,
            obj,
            def.sql(&temporary, &self.qualified),
            format!(
                "{} The new definition is built as {} while the old index keeps serving queries until it is dropped.",
                Self::index_effect(&def),
                quoted(&temporary)
            ),
            vec![
                format!("The temporary name {} is free among all target relations.", quoted(&temporary)),
                "Each indexed target column has the reference type or is created by an earlier step.".into(),
            ],
        );
        let built = builder.push(Group::Index, build, after);
        let mut drop = step(
            Step::DropIndex,
            obj,
            format!("DROP INDEX {index};"),
            "Removes the index with the old definition. The replacement from the previous step takes its name in the next step.".into(),
            vec![
                "The live index is a standalone index that no constraint uses.".into(),
                "Its definition matches the target capture.".into(),
            ],
        );
        drop.risk.destructive = true;
        let dropped = builder.push(Group::Index, drop, vec![built]);
        let rename = step(
            Step::RenameIndex,
            obj,
            format!(
                "ALTER INDEX {}.{}\n  RENAME TO {};",
                quoted(self.schema),
                quoted(&temporary),
                quoted(&obj.name)
            ),
            "Gives the replacement index the reviewed name. Queries use the new definition after commit.".into(),
            vec![format!("The earlier steps built {} and dropped the old index.", quoted(&temporary))],
        );
        builder.push(Group::Index, rename, vec![built, dropped]);
        taken.insert(temporary);
        Ok(())
    }

    fn drop_index(
        &self,
        builder: &mut Builder,
        obj: &ComparisonObject,
    ) -> Result<(), &'static str> {
        self.removable(&obj.name)?;
        let mut proposal = step(
            Step::DropIndex,
            obj,
            format!("DROP INDEX {}.{};", quoted(self.schema), quoted(&obj.name)),
            "Removes an index that the reference does not have. Queries that used it may become slower, and restoring it requires a new index build.".into(),
            vec![
                "The live index is a standalone index that no constraint uses.".into(),
                "Its definition matches the target capture.".into(),
            ],
        );
        proposal.risk.destructive = true;
        builder.push(Group::DropIndex, proposal, vec![]);
        Ok(())
    }

    fn drop_column(
        &self,
        builder: &mut Builder,
        obj: &ComparisonObject,
    ) -> Result<(), &'static str> {
        let name = obj.name.as_str();
        // Decode supported definitions exactly. Any other definition that merely
        // mentions the name is treated as a possible dependency.
        let index_refers = |i: &SnapshotIndex| {
            IndexDefinition::parse(self.schema, &self.target.name, &i.name, &i.definition)
                .map_or(i.definition.contains(name), |d| {
                    d.keys.iter().any(|k| k.column == name)
                })
        };
        let key_refers = |k: &SnapshotKey| {
            k.definition.as_deref().is_none_or(|d| {
                CheckDefinition::parse(d).map_or(d.contains(name), |c| c.columns().contains(&name))
            })
        };
        if self.target.indexes.iter().any(index_refers) || self.target.keys.iter().any(key_refers) {
            return Err(
                "A captured index or constraint on the target may refer to this column. PostgreSQL would refuse the drop or remove those objects too. After that object is removed, a new comparison can plan the drop.",
            );
        }
        let mut proposal = step(
            Step::DropColumn,
            obj,
            format!("ALTER TABLE ONLY {}\n  DROP COLUMN {};", self.qualified, quoted(name)),
            "Removes the column that the reference does not have, together with every stored value in it. PostgreSQL marks the column dropped without rewriting the table. The values cannot be recovered from the target afterwards.".into(),
            vec![
                "No view, constraint, index, sequence or other object depends on the live column. PostgreSQL refuses the drop otherwise.".into(),
                "The column is not part of an inheritance hierarchy.".into(),
            ],
        );
        proposal.risk.destructive = true;
        builder.push(Group::DropColumn, proposal, vec![]);
        Ok(())
    }

    fn check(
        &self,
        side: &BTreeMap<&str, &SnapshotKey>,
        name: &str,
    ) -> Result<CheckDefinition, &'static str> {
        side.get(name)
            .and_then(|k| k.definition.as_deref())
            .and_then(CheckDefinition::parse)
            .ok_or(
                "The CHECK expression is outside the supported forms: column comparisons with built-in constants and casts, AND, OR, NOT, NULL tests and ANY or ALL over an ARRAY.",
            )
    }

    fn drop_check(&self, builder: &mut Builder, obj: &ComparisonObject) -> usize {
        let mut proposal = step(
            Step::DropCheck,
            obj,
            format!("ALTER TABLE ONLY {}\n  DROP CONSTRAINT {};", self.qualified, quoted(&obj.name)),
            "Removes the target CHECK constraint. PostgreSQL stops enforcing it for writes after commit.".into(),
            vec![
                "The live constraint is a local CHECK constraint on this table.".into(),
                "Its definition matches the target capture.".into(),
            ],
        );
        proposal.risk.destructive = true;
        builder.push(Group::DropCheck, proposal, vec![])
    }

    /// `definition` is the reference constraint, decoded by the CHECK grammar.
    fn validate_check(
        &self,
        builder: &mut Builder,
        obj: &ComparisonObject,
        definition: &CheckDefinition,
        after: Vec<usize>,
    ) {
        let mut proposal = step(
            Step::ValidateCheck,
            obj,
            format!("ALTER TABLE ONLY {}\n  VALIDATE CONSTRAINT {};", self.qualified, quoted(&obj.name)),
            String::new(),
            vec![
                "The constraint exists on the target and is marked NOT VALID.".into(),
                "Existing rows satisfy the expression. Otherwise PostgreSQL reports the violation and the constraint stays NOT VALID.".into(),
            ],
        );
        proposal.risk.data = Data::Validates;
        proposal.definition = Some(definition.validated());
        builder.push(Group::Validate, proposal, after);
    }

    fn add_check(
        &self,
        builder: &mut Builder,
        obj: &ComparisonObject,
        dropped: Option<usize>,
    ) -> Result<(), &'static str> {
        let def = self.check(&self.source_keys, &obj.name)?;
        let mut after = self.columns_ready(&def.columns()).ok_or(
            "The constraint refers to a column with no compatible target column or accepted creation step.",
        )?;
        after.extend(dropped);
        let add = step(
            Step::AddCheck,
            obj,
            format!(
                "ALTER TABLE ONLY {}\n  ADD CONSTRAINT {} {} NOT VALID;",
                self.qualified,
                quoted(&obj.name),
                def.sql()
            ),
            "Adds the CHECK constraint as NOT VALID without reading existing rows. PostgreSQL enforces it for rows written after commit.".into(),
            vec![
                "The constraint name is free on the target table or is dropped by an earlier step.".into(),
                "Each referenced target column has the reference type or is created by an earlier step.".into(),
            ],
        );
        let added = builder.push(Group::AddCheck, add, after);
        if !def.not_valid {
            self.validate_check(builder, obj, &def, vec![added]);
        }
        Ok(())
    }

    fn changed_check(
        &self,
        builder: &mut Builder,
        obj: &ComparisonObject,
    ) -> Result<(), &'static str> {
        let source = self.check(&self.source_keys, &obj.name)?;
        if let Ok(target) = self.check(&self.target_keys, &obj.name)
            && source.same_expression(&target)
        {
            if target.not_valid && !source.not_valid {
                self.validate_check(builder, obj, &source, vec![]);
                return Ok(());
            }
            return Err(
                "The target has already validated the same expression. Marking it NOT VALID again needs a separate decision.",
            );
        }
        // Validate the replacement before dropping anything.
        self.columns_ready(&source.columns()).ok_or(
            "The constraint refers to a column with no compatible target column or accepted creation step.",
        )?;
        let dropped = self.drop_check(builder, obj);
        self.add_check(builder, obj, Some(dropped))
    }
}

fn omitted_reason(obs: &ComparisonObservation) -> &'static str {
    match (obs.classification, obs.object.kind) {
        (Class::ReferenceOnly, Kind::Column) => {
            "This column or a preceding required column cannot be appended in the reference order with a supported built-in type, its nullability and a constant default."
        }
        (Class::ReferenceOnly, Kind::Table) => {
            "Recreating a table requires additional constraints, ownership and privilege metadata beyond format 1."
        }
        (Class::TargetOnly, Kind::Table) => {
            "Dropping the target table could discard rows and affect dependencies outside the captured schema."
        }
        (Class::Uncertain, _) => {
            "One capture cannot establish this object. Recapture both schemas with the current version."
        }
        (_, Kind::Key) => {
            "Changing a primary key, foreign key, UNIQUE or EXCLUDE constraint can affect existing rows and future writes and needs a separate decision."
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
        let mut taken: BTreeSet<String> = self
            .target
            .tables
            .iter()
            .flat_map(|t| {
                std::iter::once(t.name.clone()).chain(t.indexes.iter().map(|i| i.name.clone()))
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
            for obs in group {
                let obj = &obs.object;
                let key_kind = |side: &BTreeMap<&str, &SnapshotKey>| {
                    side.get(obj.name.as_str()).map(|k| k.kind)
                };
                let checks = obj.kind == Kind::Key
                    && [&pair.source_keys, &pair.target_keys]
                        .iter()
                        .filter_map(|side| key_kind(side))
                        .all(|k| k == SnapshotKeyKind::Check);
                let result = match (obs.classification, obj.kind) {
                    _ if !scope_reviewable || !reviewable_identifier(&obj.name) => Err(HIDDEN_NAME),
                    (Class::ReferenceOnly, Kind::Column)
                        if pair.added.contains_key(obj.name.as_str()) =>
                    {
                        continue;
                    }
                    (Class::TargetOnly, Kind::Column) => pair.drop_column(&mut builder, obj),
                    (Class::Changed, Kind::Column) => pair.default(obj).map(|(g, s, after)| {
                        builder.push(g, s, after);
                    }),
                    (Class::ReferenceOnly, Kind::Index) => {
                        pair.create_index(&mut builder, obj, &mut taken)
                    }
                    (Class::Changed, Kind::Index) => {
                        pair.replace_index(&mut builder, obj, &mut taken)
                    }
                    (Class::TargetOnly, Kind::Index) => pair.drop_index(&mut builder, obj),
                    (Class::ReferenceOnly, Kind::Key) if checks => {
                        pair.add_check(&mut builder, obj, None)
                    }
                    (Class::Changed, Kind::Key) if checks => pair.changed_check(&mut builder, obj),
                    (Class::TargetOnly, Kind::Key) if checks => {
                        pair.drop_check(&mut builder, obj);
                        Ok(())
                    }
                    _ => Err(omitted_reason(obs)),
                };
                if let Err(reason) = result {
                    let mut item = omission(obs, reason);
                    if obj.kind == Kind::Key && obs.classification != Class::Uncertain {
                        let a = key_kind(&pair.source_keys);
                        let b = key_kind(&pair.target_keys);
                        if a.is_none() || b.is_none() || a == b {
                            item.key_kind = a.or(b);
                        }
                    }
                    builder.omitted.push(item);
                }
            }
        }
        let steps = finish(builder.proposals);
        let mut sql = String::new();
        for (n, transaction) in [1, 2].into_iter().enumerate() {
            let mut statements = steps
                .iter()
                .filter(|s| s.transaction == transaction)
                .peekable();
            if statements.peek().is_none() {
                continue;
            }
            if n == 1 {
                sql.push_str("\n\n-- Runs after the first transaction commits. A failed validation leaves the constraint NOT VALID.\n");
            }
            sql.push_str("BEGIN;\n\n");
            for step in statements {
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

/// Order proposals, number them, resolve dependencies, assign transactions and
/// describe the lock each step's transaction holds on its table.
fn finish(proposals: Vec<Proposal>) -> Vec<MigrationStep> {
    let mut order: Vec<_> = (0..proposals.len()).collect();
    order.sort_by_key(|&id| (proposals[id].group, id));
    let mut numbers = vec![0; proposals.len()];
    for (position, &id) in order.iter().enumerate() {
        numbers[id] = position as u32 + 1;
    }
    let separate = proposals.iter().any(|p| p.group != Group::Validate);
    let mut steps: Vec<MigrationStep> = order
        .iter()
        .map(|&id| {
            let p = &proposals[id];
            let mut s = p.step.clone();
            s.number = numbers[id];
            s.depends_on = p.after.iter().map(|&a| numbers[a]).collect();
            s.depends_on.sort_unstable();
            s.depends_on.dedup();
            if p.group == Group::Validate && separate {
                s.transaction = 2;
            }
            s
        })
        .collect();
    let mut held: BTreeMap<(u32, String), Blocking> = BTreeMap::new();
    for s in &steps {
        let mode = lock_mode(s.kind);
        held.entry((s.transaction, s.object.table.clone()))
            .and_modify(|m| *m = (*m).max(mode))
            .or_insert(mode);
    }
    for s in &mut steps {
        let table = held[&(s.transaction, s.object.table.clone())];
        s.risk.blocking = table;
        s.lock = lock_text(lock_mode(s.kind), table);
        if s.kind == Step::CreateIndex || s.kind == Step::BuildReplacementIndex {
            s.risk.data = Data::Scans;
        }
        if s.kind == Step::ValidateCheck {
            s.effect = if s.transaction == 2 {
                "Reads every existing row in a separate transaction after the first one commits. If a row violates the constraint, PostgreSQL reports it, nothing from this transaction commits and the constraint stays NOT VALID.".into()
            } else {
                "Reads every existing row. If a row violates the constraint, PostgreSQL reports it and the transaction rolls back, leaving the constraint NOT VALID.".into()
            };
        }
    }
    steps
}

#[cfg(test)]
mod tests;
