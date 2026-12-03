//! Reconstruct the reviewed transaction's expected target and compare one fresh
//! complete observation. These observations never establish who performed a write.
use super::{MigrationPlan, Step};
use crate::comparison::Comparison;
use datastratum_core::{
    ComparisonKind, ComparisonObject, SnapshotContent, SnapshotCoverage, SnapshotTable,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerificationSection {
    Planned,
    Omitted,
    Additional,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifiedState {
    Expected,
    Original,
    Different,
    Unchanged,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedObject {
    pub object: ComparisonObject,
    pub section: VerificationSection,
    pub state: VerifiedState,
}
/// What one fresh observation shows about one transaction of a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedTransaction {
    /// Every object the transaction changes shows its state after the
    /// transaction or after a later one.
    Committed,
    /// Every object the transaction changes shows its state before it.
    NotCommitted,
    /// The objects show neither, for example after another change.
    Undetermined,
}

#[derive(Debug)]
pub struct MigrationVerification {
    pub expected: bool,
    pub original: bool,
    pub rows: Vec<VerifiedObject>,
}

fn positions<T>(items: &[T], name: impl Fn(&T) -> &str) -> BTreeMap<String, usize> {
    items
        .iter()
        .enumerate()
        .map(|(i, t)| (name(t).to_owned(), i))
        .collect()
}
fn deltas(a: &SnapshotContent, b: &SnapshotContent) -> Option<BTreeSet<ComparisonObject>> {
    let comparison = Comparison::new("before".into(), "observed".into(), a.clone(), b.clone())?;
    Some(
        comparison
            .observations
            .into_iter()
            .map(|o| o.object)
            .collect(),
    )
}
fn changed(objects: &BTreeSet<ComparisonObject>, obj: &ComparisonObject) -> bool {
    objects.contains(obj)
        || objects.contains(&ComparisonObject {
            table: obj.table.clone(),
            kind: ComparisonKind::Table,
            name: obj.table.clone(),
        })
}

impl Comparison {
    pub fn reference(&self) -> &SnapshotContent {
        &self.reference
    }
    pub fn target(&self) -> &SnapshotContent {
        &self.target
    }

    pub fn expected_migration_target(&self, plan: &MigrationPlan) -> Option<SnapshotContent> {
        if self.planning_limited() || plan.steps.is_empty() {
            return None;
        }
        let mut expected = self.target.clone();
        let positions = positions(&expected.tables, |t| &t.name);
        let source: BTreeMap<_, _> = self.reference.tables.iter().map(|t| (&t.name, t)).collect();
        // Only supported fields are projected. Target-only columns keep their
        // native order, and appending a column preserves their position.
        for s in &plan.steps {
            let table = &mut expected.tables[*positions.get(&s.object.table)?];
            let r = source.get(&s.object.table)?;
            let name = &s.object.name;
            let source_key = || r.keys.iter().find(|k| &k.name == name);
            match s.kind {
                Step::AddColumn => table
                    .columns
                    .push(r.columns.iter().find(|c| &c.name == name)?.clone()),
                Step::SetDefault | Step::DropDefault => {
                    let new = &r
                        .columns
                        .iter()
                        .find(|c| &c.name == name)?
                        .default_expression;
                    table
                        .columns
                        .iter_mut()
                        .find(|c| &c.name == name)?
                        .default_expression
                        .clone_from(new);
                }
                Step::DropColumn => table.columns.retain(|c| &c.name != name),
                Step::CreateIndex | Step::RenameIndex => table
                    .indexes
                    .push(r.indexes.iter().find(|i| &i.name == name)?.clone()),
                Step::BuildReplacementIndex => (),
                Step::DropIndex => table.indexes.retain(|i| &i.name != name),
                Step::DropCheck => table.keys.retain(|k| &k.name != name),
                Step::AddCheck => {
                    let mut key = source_key()?.clone();
                    let definition = key.definition.as_mut()?;
                    if !definition.ends_with(" NOT VALID") {
                        definition.push_str(" NOT VALID");
                    }
                    table.keys.push(key);
                }
                Step::ValidateCheck => {
                    let validated = source_key()?.definition.clone();
                    match table.keys.iter_mut().find(|k| &k.name == name) {
                        Some(key) => key.definition = validated,
                        None => return None,
                    }
                }
            }
        }
        // The catalog lists indexes and constraints by name in C collation.
        for table in &mut expected.tables {
            table.indexes.sort_by(|a, b| a.name.cmp(&b.name));
            table.keys.sort_by(|a, b| a.name.cmp(&b.name));
        }
        Some(expected)
    }

    /// One entry per transaction of the plan, in order. Only the objects the
    /// plan changes are compared, so unrelated changes do not hide the outcome.
    pub fn observed_transactions(
        &self,
        plan: &MigrationPlan,
        observed: &SnapshotContent,
    ) -> Option<Vec<ObservedTransaction>> {
        let count = plan.steps.iter().map(|s| s.transaction).max()?;
        // states[t] is the expected target once transactions 1 through t committed.
        let mut states = vec![deltas(&self.target, observed)?];
        for t in 1..=count {
            let through = MigrationPlan {
                steps: plan
                    .steps
                    .iter()
                    .filter(|s| s.transaction <= t)
                    .cloned()
                    .collect(),
                omissions: vec![],
                sql: String::new(),
            };
            states.push(deltas(
                &self.expected_migration_target(&through)?,
                observed,
            )?);
        }
        let mut seen: Vec<_> = (1..=count as usize)
            .map(|t| {
                let objects = plan
                    .steps
                    .iter()
                    .filter(|s| s.transaction as usize == t)
                    .map(|s| &s.object);
                let (mut after, mut before) = (true, true);
                for o in objects {
                    let done = states[t..].iter().any(|d| !changed(d, o));
                    let original = !changed(&states[t - 1], o);
                    after &= done;
                    before &= original;
                }
                match (after, before) {
                    (true, false) => ObservedTransaction::Committed,
                    (false, true) => ObservedTransaction::NotCommitted,
                    _ => ObservedTransaction::Undetermined,
                }
            })
            .collect();
        // A transaction starts only after the previous one committed.
        for t in 1..seen.len() {
            if seen[t - 1] == ObservedTransaction::NotCommitted {
                seen[t] = ObservedTransaction::NotCommitted;
            }
        }
        for t in (1..seen.len()).rev() {
            if seen[t] == ObservedTransaction::Committed {
                seen[t - 1] = ObservedTransaction::Committed;
            }
        }
        Some(seen)
    }

    pub fn migration_verification(
        &self,
        plan: &MigrationPlan,
        observed: &SnapshotContent,
    ) -> Option<MigrationVerification> {
        if observed.coverage != SnapshotCoverage::CapturedScope
            || observed
                .tables
                .iter()
                .flat_map(|t| &t.keys)
                .any(|k| k.definition.is_none())
        {
            return None;
        }
        let expected = self.expected_migration_target(plan)?;
        let deviations = deltas(&expected, observed)?;
        let baseline_changes = deltas(&self.target, observed)?;
        let by_table = |content: &SnapshotContent| -> BTreeMap<String, usize> {
            positions(&content.tables, |t: &SnapshotTable| &t.name)
        };
        let baseline_tables = by_table(&self.target);
        let live_tables = by_table(observed);
        let mut rows = Vec::new();
        let mut covered = BTreeSet::new();
        for s in &plan.steps {
            let object = &s.object;
            let state = if !changed(&deviations, object) {
                VerifiedState::Expected
            } else if !changed(&baseline_changes, object) {
                VerifiedState::Original
            } else {
                VerifiedState::Different
            };
            rows.push(VerifiedObject {
                object: object.clone(),
                section: VerificationSection::Planned,
                state,
            });
            covered.insert(object.clone());
        }
        for o in &plan.omissions {
            let object = &o.observation.object;
            let differs = if object.kind == ComparisonKind::Table {
                baseline_tables
                    .get(&object.table)
                    .map(|i| &self.target.tables[*i])
                    != live_tables.get(&object.table).map(|i| &observed.tables[*i])
            } else {
                changed(&baseline_changes, object)
            };
            rows.push(VerifiedObject {
                object: object.clone(),
                section: VerificationSection::Omitted,
                state: if differs {
                    VerifiedState::Different
                } else {
                    VerifiedState::Unchanged
                },
            });
            covered.insert(object.clone());
        }
        for object in deviations.difference(&covered) {
            rows.push(VerifiedObject {
                object: object.clone(),
                section: VerificationSection::Additional,
                state: VerifiedState::Different,
            });
        }
        Some(MigrationVerification {
            expected: expected == *observed,
            original: self.target == *observed,
            rows,
        })
    }
}
