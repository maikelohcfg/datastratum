//! Read-only physical relationships projected from a verified, immutable format-1 capture.
//! This module has no database session. Limited-role definitions stay limited offline.
mod grammar;
#[cfg(test)]
mod tests;

use datastratum_core::{
    ErDetail, ErKey, ErKeyState, ErPage, ErPair, ErTable, SnapshotContent, SnapshotKey,
    SnapshotKeyKind, SnapshotTable,
};
use datastratum_postgres::snapshot::{BYTE_LIMIT, ENTRY_LIMIT, FIELD_LIMIT, TABLE_LIMIT};
use std::collections::{BTreeMap, BTreeSet};

const PAGE: usize = 4;
const SIDE: usize = 3;
const INVALID: &str = "The saved PostgreSQL relationship metadata is unavailable.";
const FOCUS: &str = "Choose a table from this saved snapshot.";
const UNKNOWN_KEY: &str = "Choose a foreign key on a table in this snapshot neighborhood.";
const INVALID_PAGE: &str = "Choose an available relationship page.";

type Result<T> = std::result::Result<T, &'static str>;

struct Relation<'a> {
    table: &'a SnapshotTable,
    columns: BTreeSet<&'a str>,
}

impl Relation<'_> {
    fn has_columns(&self, names: &[String]) -> bool {
        names
            .iter()
            .all(|name| self.columns.contains(name.as_str()))
    }

    fn node(&self) -> ErTable {
        let primary_key = self
            .table
            .keys
            .iter()
            .find(|key| key.kind == SnapshotKeyKind::Primary)
            .and_then(|key| key.definition.as_deref())
            .and_then(grammar::primary)
            .filter(|names| self.has_columns(names))
            .unwrap_or_default();
        ErTable {
            name: self.table.name.clone(),
            primary_key,
            column_count: self.table.columns.len() as u32,
        }
    }
}

struct Catalog<'a> {
    schema: &'a str,
    tables: BTreeMap<&'a str, Relation<'a>>,
}

fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 63 && !s.contains('\0')
}

impl<'a> Catalog<'a> {
    fn new(id: &str, fingerprint: &str, content: &'a SnapshotContent) -> Result<Self> {
        if id.is_empty()
            || id.len() > 64
            || fingerprint.len() != 64
            || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
            || content.format_version != 1
            || !valid_name(&content.schema)
            || content.tables.len() > TABLE_LIMIT
        {
            return Err(INVALID);
        }
        let mut tables = BTreeMap::new();
        let mut entry_count = 0;
        let mut key_bytes = 0;
        for table in &content.tables {
            entry_count += table.columns.len() + table.keys.len() + table.indexes.len();
            if entry_count > ENTRY_LIMIT || !valid_name(&table.name) {
                return Err(INVALID);
            }
            let mut columns = BTreeSet::new();
            for col in &table.columns {
                if !valid_name(&col.name) || !columns.insert(col.name.as_str()) {
                    return Err(INVALID);
                }
            }
            let mut keys = BTreeSet::new();
            for key in &table.keys {
                if !valid_name(&key.name) || !keys.insert(key.name.as_str()) {
                    return Err(INVALID);
                }
                if let Some(def) = &key.definition {
                    key_bytes += def.len();
                    if key_bytes > BYTE_LIMIT
                        || def.is_empty()
                        || def.len() > FIELD_LIMIT as usize
                        || def.contains('\0')
                    {
                        return Err(INVALID);
                    }
                }
            }
            if tables
                .insert(table.name.as_str(), Relation { table, columns })
                .is_some()
            {
                return Err(INVALID);
            }
        }
        Ok(Self {
            schema: &content.schema,
            tables,
        })
    }

    // Match every source column to its observed table. A visible target outside
    // the capture contributes only the identifiers actually present in the FK.
    fn describe(&self, source: &Relation<'_>, key: &SnapshotKey) -> (ErKey, Vec<ErPair>) {
        let mut row = ErKey {
            source: source.table.name.clone(),
            name: key.name.clone(),
            state: ErKeyState::Hidden,
            target_schema: None,
            target: None,
        };
        let Some(definition) = key.definition.as_deref() else {
            return (row, vec![]);
        };
        row.state = ErKeyState::DefinitionOnly;
        let Some(fk) = grammar::foreign(definition) else {
            return (row, vec![]);
        };
        if !source.has_columns(&fk.source_columns) {
            return (row, vec![]);
        }
        let captured = (fk.schema == self.schema)
            .then(|| self.tables.get(fk.table.as_str()))
            .flatten();
        row.state = match captured {
            Some(t) if t.has_columns(&fk.target_columns) => ErKeyState::Captured,
            Some(_) => return (row, vec![]),
            None => ErKeyState::External,
        };
        row.target_schema = Some(fk.schema);
        row.target = Some(fk.table);
        let pairs = fk
            .source_columns
            .into_iter()
            .zip(fk.target_columns)
            .map(|(source, target)| ErPair { source, target })
            .collect();
        (row, pairs)
    }

    fn incident(&self, focus: &str) -> Vec<ErKey> {
        let mut keys = Vec::new();
        for source in self.tables.values() {
            for key in source
                .table
                .keys
                .iter()
                .filter(|key| key.kind == SnapshotKeyKind::Foreign)
            {
                let (row, _) = self.describe(source, key);
                if touches(&row, focus) {
                    keys.push(row);
                }
            }
        }
        keys.sort_by(|a, b| (&a.source, &a.name).cmp(&(&b.source, &b.name)));
        keys
    }
}

fn touches(key: &ErKey, focus: &str) -> bool {
    key.source == focus
        || (key.state == ErKeyState::Captured && key.target.as_deref() == Some(focus))
}

fn mappable(key: &ErKey) -> bool {
    matches!(key.state, ErKeyState::Captured | ErKeyState::External)
}

fn matches_filter(key: &ErKey, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let target = match (&key.target_schema, &key.target) {
        (Some(schema), Some(table)) => format!("{schema}.{table}"),
        _ => String::new(),
    };
    let state = match key.state {
        ErKeyState::Captured => "captured target",
        ErKeyState::External => "external reference",
        ErKeyState::Hidden => "definition unavailable",
        ErKeyState::DefinitionOnly => "definition only",
    };
    [&key.name, &key.source, &target]
        .iter()
        .any(|field| field.to_lowercase().contains(filter))
        || state.contains(filter)
}

/// The host verifies the supplied ID and fingerprint against the saved contents
/// before calling. Only a selected neighborhood and a four-item relationship
/// page cross IPC. Full deparsed definitions are returned one at a time by detail.
pub fn page(
    snapshot_id: &str,
    fingerprint: &str,
    content: &SnapshotContent,
    focus: Option<&str>,
    filter: &str,
    offset: u32,
) -> Result<ErPage> {
    if filter.len() > 256 || filter.contains('\0') {
        return Err("The relationship filter exceeds the supported text limit.");
    }
    let catalog = Catalog::new(snapshot_id, fingerprint, content)?;
    let focus = match focus {
        Some(name) => Some(*catalog.tables.get_key_value(name).ok_or(FOCUS)?.0),
        None => catalog.tables.keys().next().copied(),
    };
    let keys = focus.map(|name| catalog.incident(name)).unwrap_or_default();
    let mapped = keys.iter().filter(|key| mappable(key)).count() as u32;
    let mut graph = Vec::new();
    let mut node_names = BTreeSet::new();
    if let Some(focus) = focus {
        node_names.insert(focus);
        let incoming = keys.iter().filter(|key| key.source != focus).take(SIDE);
        let outgoing = |state| {
            keys.iter()
                .filter(move |key| key.source == focus && key.state == state)
        };
        // Self-references are outgoing. Repeated and reciprocal constraints keep
        // separate identities even where their rendered nodes coincide.
        let outgoing = outgoing(ErKeyState::Captured)
            .chain(outgoing(ErKeyState::External))
            .take(SIDE);
        for key in incoming.chain(outgoing) {
            node_names.insert(&key.source);
            if key.state == ErKeyState::Captured {
                node_names.insert(key.target.as_deref().ok_or(INVALID)?);
            }
            graph.push(key.clone());
        }
    }
    let nodes = node_names
        .into_iter()
        .map(|name| catalog.tables[name].node())
        .collect();
    let filter = filter.to_lowercase();
    let filtered: Vec<_> = keys
        .iter()
        .filter(|key| matches_filter(key, &filter))
        .collect();
    let start = offset as usize;
    if !start.is_multiple_of(PAGE) || (start != 0 && start >= filtered.len()) {
        return Err(INVALID_PAGE);
    }
    let items = filtered
        .iter()
        .skip(start)
        .take(PAGE)
        .map(|key| (*key).clone())
        .collect();
    let next = start + PAGE;
    Ok(ErPage {
        snapshot_id: snapshot_id.into(),
        fingerprint: fingerprint.into(),
        focus: focus.map(str::to_owned),
        tables: catalog.tables.keys().map(|name| (*name).into()).collect(),
        nodes,
        graph,
        items,
        total: keys.len() as u32,
        mapped,
        filtered: filtered.len() as u32,
        offset,
        next_offset: (next < filtered.len()).then_some(next as u32),
    })
}

pub fn detail(
    snapshot_id: &str,
    fingerprint: &str,
    content: &SnapshotContent,
    focus: &str,
    source: &str,
    name: &str,
) -> Result<ErDetail> {
    let catalog = Catalog::new(snapshot_id, fingerprint, content)?;
    if !catalog.tables.contains_key(focus) {
        return Err(FOCUS);
    }
    let source = catalog.tables.get(source).ok_or(UNKNOWN_KEY)?;
    let key = source
        .table
        .keys
        .iter()
        .find(|key| key.kind == SnapshotKeyKind::Foreign && key.name == name)
        .ok_or(UNKNOWN_KEY)?;
    let (summary, pairs) = catalog.describe(source, key);
    if !touches(&summary, focus) {
        return Err(UNKNOWN_KEY);
    }
    Ok(ErDetail {
        snapshot_id: snapshot_id.into(),
        fingerprint: fingerprint.into(),
        key: summary,
        pairs,
        definition: key.definition.clone(),
    })
}
