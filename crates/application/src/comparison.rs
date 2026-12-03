//! Exact-name comparison of two verified PostgreSQL format-1 observations.
pub mod migration;
use datastratum_core::{
    ComparisonClass as Class, ComparisonCounts, ComparisonDetail, ComparisonEvidence as Evidence,
    ComparisonKind as Kind, ComparisonObject, ComparisonObservation, ComparisonPage,
    SnapshotContent, SnapshotCoverage, SnapshotTable, SnapshotTableSummary,
};
use std::collections::{BTreeMap, BTreeSet};

pub struct Comparison {
    reference_id: String,
    target_id: String,
    reference: SnapshotContent,
    target: SnapshotContent,
    observations: Vec<ComparisonObservation>,
    counts: ComparisonCounts,
}

// Keep the catalog order in the source vectors, and match immutable objects by exact name.
fn by_name<T>(entries: &[T], name: impl Fn(&T) -> &str) -> BTreeMap<&str, &T> {
    entries.iter().map(|entry| (name(entry), entry)).collect()
}

fn shared_ranks<'a>(
    entries: &'a [datastratum_core::SnapshotColumn],
    other: &BTreeMap<&str, &datastratum_core::SnapshotColumn>,
) -> BTreeMap<&'a str, usize> {
    entries
        .iter()
        .map(|c| c.name.as_str())
        .filter(|n| other.contains_key(n))
        .enumerate()
        .map(|(rank, name)| (name, rank))
        .collect()
}

fn compare_members<T>(
    observations: &mut Vec<ComparisonObservation>,
    table: &str,
    kind: Kind,
    left: &BTreeMap<&str, &T>,
    right: &BTreeMap<&str, &T>,
    shared: impl Fn(&str, &T, &T) -> Option<Class>,
) {
    let names: BTreeSet<_> = left.keys().chain(right.keys()).copied().collect();
    for name in names {
        let l = left.get(name);
        let r = right.get(name);
        let class = match (l, r) {
            (Some(l), Some(r)) => shared(name, l, r),
            (Some(_), None) => Some(Class::ReferenceOnly),
            (None, Some(_)) => Some(Class::TargetOnly),
            (None, None) => unreachable!("exact-name union"),
        };
        if let Some(classification) = class {
            observations.push(ComparisonObservation {
                object: ComparisonObject {
                    table: table.into(),
                    kind,
                    name: name.into(),
                },
                classification,
            });
        }
    }
}

/// `partial_checks` is set when only one capture recorded CHECK, UNIQUE or EXCLUDE constraints.
/// The other capture cannot establish their absence.
fn compare_table(
    out: &mut Vec<ComparisonObservation>,
    l: &SnapshotTable,
    r: &SnapshotTable,
    partial_checks: bool,
) {
    let left = by_name(&l.columns, |c| &c.name);
    let right = by_name(&r.columns, |c| &c.name);
    let lr = shared_ranks(&l.columns, &right);
    let rr = shared_ranks(&r.columns, &left);
    compare_members(out, &l.name, Kind::Column, &left, &right, |name, a, b| {
        (a != b || lr[name] != rr[name]).then_some(Class::Changed)
    });
    let left_keys = by_name(&l.keys, |k| &k.name);
    let right_keys = by_name(&r.keys, |k| &k.name);
    let first = out.len();
    compare_members(
        out,
        &l.name,
        Kind::Key,
        &left_keys,
        &right_keys,
        |_, a, b| {
            if a.definition.is_none() || b.definition.is_none() {
                Some(Class::Uncertain)
            } else {
                (a != b).then_some(Class::Changed)
            }
        },
    );
    if partial_checks {
        for o in &mut out[first..] {
            let key = left_keys
                .get(o.object.name.as_str())
                .or_else(|| right_keys.get(o.object.name.as_str()));
            if o.classification != Class::Changed && key.is_some_and(|k| k.kind.table_constraint())
            {
                o.classification = Class::Uncertain;
            }
        }
    }
    compare_members(
        out,
        &l.name,
        Kind::Index,
        &by_name(&l.indexes, |i| &i.name),
        &by_name(&r.indexes, |i| &i.name),
        |_, a, b| (a != b).then_some(Class::Changed),
    );
}

impl Comparison {
    /// Inputs are verified immutable contents in their native format-1 catalog order.
    pub fn new(
        reference_id: String,
        target_id: String,
        reference: SnapshotContent,
        target: SnapshotContent,
    ) -> Option<Self> {
        if reference_id == target_id
            || reference.schema != target.schema
            || reference.format_version != 1
            || target.format_version != 1
        {
            return None;
        }
        let mut observations = Vec::new();
        let left = by_name(&reference.tables, |t| &t.name);
        let right = by_name(&target.tables, |t| &t.name);
        for table in left
            .keys()
            .chain(right.keys())
            .copied()
            .collect::<BTreeSet<_>>()
        {
            let l = left.get(table);
            let r = right.get(table);
            if let (Some(a), Some(b)) = (l, r) {
                compare_table(
                    &mut observations,
                    a,
                    b,
                    reference.table_constraints != target.table_constraints,
                );
            } else {
                let (coverage, side) = if l.is_some() {
                    (target.coverage, Class::ReferenceOnly)
                } else {
                    (reference.coverage, Class::TargetOnly)
                };
                observations.push(ComparisonObservation {
                    object: ComparisonObject {
                        table: table.into(),
                        kind: Kind::Table,
                        name: table.into(),
                    },
                    classification: if coverage == SnapshotCoverage::Limited {
                        Class::Uncertain
                    } else {
                        side
                    },
                });
            }
        }
        let mut counts = ComparisonCounts::default();
        for item in &observations {
            match item.classification {
                Class::Changed => counts.changed += 1,
                Class::ReferenceOnly => counts.reference_only += 1,
                Class::TargetOnly => counts.target_only += 1,
                Class::Uncertain => counts.uncertain += 1,
            }
        }
        Some(Self {
            reference_id,
            target_id,
            reference,
            target,
            observations,
            counts,
        })
    }

    /// Names fit PostgreSQL's 63-byte identifier bound; at most 32 list rows leave the service.
    pub fn page(&self, filter: Option<Class>, offset: u32) -> ComparisonPage {
        const PAGE: usize = 32;
        let mut filtered = self
            .observations
            .iter()
            .filter(|o| filter.is_none_or(|f| o.classification == f))
            .skip(offset as usize);
        let items = filtered.by_ref().take(PAGE).cloned().collect();
        let next_offset = filtered.next().map(|_| offset + PAGE as u32);
        ComparisonPage {
            reference_id: self.reference_id.clone(),
            target_id: self.target_id.clone(),
            filter,
            counts: self.counts,
            offset,
            items,
            next_offset,
        }
    }

    pub fn detail(&self, object: &ComparisonObject) -> Option<ComparisonDetail> {
        let pos = self
            .observations
            .binary_search_by(|o| o.object.cmp(object))
            .ok()?;
        Some(ComparisonDetail {
            reference_id: self.reference_id.clone(),
            target_id: self.target_id.clone(),
            observation: self.observations[pos].clone(),
            reference: evidence(&self.reference, object),
            target: evidence(&self.target, object),
        })
    }
}

fn evidence(content: &SnapshotContent, object: &ComparisonObject) -> Option<Evidence> {
    let table = content.tables.iter().find(|t| t.name == object.table)?;
    match object.kind {
        Kind::Table => Some(Evidence::Table {
            table: SnapshotTableSummary {
                name: table.name.clone(),
                column_count: table.columns.len() as u32,
                key_count: table.keys.len() as u32,
                index_count: table.indexes.len() as u32,
            },
        }),
        Kind::Column => table
            .columns
            .iter()
            .enumerate()
            .find(|(_, c)| c.name == object.name)
            .map(|(i, c)| Evidence::Column {
                column: c.clone(),
                position: i as u32 + 1,
            }),
        Kind::Key => table
            .keys
            .iter()
            .find(|k| k.name == object.name)
            .map(|k| Evidence::Key { key: k.clone() }),
        Kind::Index => table
            .indexes
            .iter()
            .find(|i| i.name == object.name)
            .map(|i| Evidence::Index { index: i.clone() }),
    }
}
