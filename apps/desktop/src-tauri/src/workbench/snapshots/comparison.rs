//! Both receipts and their definitions are verified inside one SQLite read transaction.
pub(crate) mod external;
pub(crate) mod migration;
use super::{Kind, Result, Snapshots, error, identifier, storage, uuid};
use datastratum_application::comparison::Comparison;
use datastratum_core::{
    ComparisonClass, ComparisonDetail, ComparisonObject, ComparisonPage, SnapshotColumn,
    SnapshotContent, SnapshotCoverage, SnapshotIndex, SnapshotKey, SnapshotKeyKind,
    SnapshotReceipt, SnapshotTable, SnapshotTableSummary,
};
use datastratum_postgres::snapshot::{
    BYTE_LIMIT, ENTRY_LIMIT, FIELD_LIMIT, TABLE_LIMIT, fingerprint,
};
use rusqlite::{Connection, OptionalExtension, Row};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use uuid::Uuid;

#[derive(PartialEq, Eq)]
struct Version {
    reference: Uuid,
    target: Uuid,
    external_changes: i64,
    local_changes: u64,
}
pub(super) struct Cached {
    version: Version,
    pub(super) comparison: Comparison,
    reference: SnapshotReceipt,
    target: SnapshotReceipt,
    plan: OnceLock<Result<migration::BoundPlan>>,
    newer: OnceLock<Result<Option<SnapshotReceipt>>>,
}

fn invalid(msg: &str) -> datastratum_core::SnapshotErrorInfo {
    error(Kind::Invalid, msg)
}
fn unavailable() -> datastratum_core::SnapshotErrorInfo {
    error(
        Kind::Storage,
        "The saved capture could not be verified. Choose another capture or retry the local read.",
    )
}
fn text<'a>(row: &'a Row<'_>, index: usize, bytes: usize) -> Result<&'a str> {
    let s = row
        .get_ref(index)
        .map_err(|_| unavailable())?
        .as_str()
        .map_err(|_| unavailable())?;
    if s.len() > bytes {
        return Err(unavailable());
    }
    Ok(s)
}
fn count(row: &Row<'_>, index: usize) -> Result<u32> {
    row.get(index).map_err(|_| unavailable())
}

pub(super) fn read_receipt(db: &Connection, id: Uuid) -> Result<SnapshotReceipt> {
    let id = id.to_string();
    let raw: Option<String> = db.query_row(
        "SELECT receipt FROM captures WHERE id=?1 AND connection=json_extract(receipt,'$.connectionId')
         AND schema_name=json_extract(receipt,'$.schema') AND sequence=json_extract(receipt,'$.sequence')
         AND json_extract(origin,'$[1]')=connection
         AND json_extract(origin,'$[2]')=json_extract(receipt,'$.connectionRevision')
         AND json_extract(origin,'$[5]')=json_extract(receipt,'$.server')
         AND json_extract(origin,'$[7]')=json_extract(receipt,'$.database')
         AND json_extract(origin,'$[8]')=json_extract(receipt,'$.role')
         AND json_extract(origin,'$[9]')=schema_name
         AND json_extract(origin,'$[10]')=json_extract(receipt,'$.coverage')
         AND length(CAST(receipt AS BLOB))<=8192",
        [&id], |r| r.get(0),
    ).optional().map_err(|_| unavailable())?;
    let receipt: SnapshotReceipt =
        serde_json::from_str(&raw.ok_or_else(unavailable)?).map_err(|_| unavailable())?;
    if receipt.id != id || identifier(&receipt.schema).is_err() {
        return Err(unavailable());
    }
    if receipt.format_version != 1 {
        return Err(invalid("Choose a PostgreSQL format v1 capture."));
    }
    if receipt.table_count as usize > TABLE_LIMIT || receipt.definition_count as usize > ENTRY_LIMIT
    {
        return Err(unavailable());
    }
    Ok(receipt)
}

pub(super) fn read_content(db: &Connection, receipt: &SnapshotReceipt) -> Result<SnapshotContent> {
    let mut content = SnapshotContent {
        format_version: receipt.format_version,
        schema: receipt.schema.clone(),
        coverage: receipt.coverage,
        tables: Vec::with_capacity(receipt.table_count as usize),
        // The fingerprint check below binds this flag to the saved content.
        table_constraints: receipt.table_constraints == Some(true),
    };
    let mut tables = db.prepare(
        "SELECT ordinal, name, columns, key_count, indexes FROM snapshot_tables WHERE capture=?1 ORDER BY ordinal LIMIT 501",
    ).map_err(|_| unavailable())?;
    let mut rows = tables.query([&receipt.id]).map_err(|_| unavailable())?;
    let mut expected = BTreeMap::new();
    while let Some(row) = rows.next().map_err(|_| unavailable())? {
        let name = text(row, 1, 63)?;
        identifier(name).map_err(|_| unavailable())?;
        let ordinal = content.tables.len();
        if ordinal >= receipt.table_count as usize
            || count(row, 0)? as usize != ordinal
            || content
                .tables
                .last()
                .is_some_and(|t| t.name.as_str() >= name)
        {
            return Err(unavailable());
        }
        let summary = SnapshotTableSummary {
            name: name.into(),
            column_count: count(row, 2)?,
            key_count: count(row, 3)?,
            index_count: count(row, 4)?,
        };
        expected.insert(name.to_owned(), (ordinal, summary));
        content.tables.push(SnapshotTable {
            name: name.into(),
            columns: vec![],
            keys: vec![],
            indexes: vec![],
        });
    }
    if content.tables.len() != receipt.table_count as usize {
        return Err(unavailable());
    }
    let mut query = db.prepare(
        "SELECT table_name,section,ordinal,body FROM snapshot_entries WHERE capture=?1 ORDER BY table_name,section,ordinal LIMIT 10001",
    ).map_err(|_| unavailable())?;
    let mut rows = query.query([&receipt.id]).map_err(|_| unavailable())?;
    let mut entries = 0;
    let mut bytes = 0;
    let mut names = BTreeSet::new();
    while let Some(row) = rows.next().map_err(|_| unavailable())? {
        entries += 1;
        let (t, counts) = expected.get(text(row, 0, 63)?).ok_or_else(unavailable)?;
        let section = text(row, 1, 7)?;
        let ordinal = count(row, 2)?;
        let body = text(row, 3, super::store::ENTRY_BYTES)?;
        bytes += body.len();
        if entries > receipt.definition_count || bytes > BYTE_LIMIT {
            return Err(unavailable());
        }
        let table = &mut content.tables[*t];
        let name = match section {
            "columns"
                if ordinal as usize == table.columns.len() && ordinal < counts.column_count =>
            {
                let col: SnapshotColumn = serde_json::from_str(body).map_err(|_| unavailable())?;
                native_text(&col.native_type)?;
                if let Some(expr) = &col.default_expression {
                    native_text(expr)?;
                }
                let name = col.name.clone();
                table.columns.push(col);
                name
            }
            "keys" if ordinal as usize == table.keys.len() && ordinal < counts.key_count => {
                let key: SnapshotKey = serde_json::from_str(body).map_err(|_| unavailable())?;
                if let Some(def) = &key.definition {
                    native_text(def)?;
                } else if key.kind != SnapshotKeyKind::Foreign
                    || receipt.coverage != SnapshotCoverage::Limited
                {
                    return Err(unavailable());
                }
                let name = key.name.clone();
                table.keys.push(key);
                name
            }
            "indexes"
                if ordinal as usize == table.indexes.len() && ordinal < counts.index_count =>
            {
                let index: SnapshotIndex = serde_json::from_str(body).map_err(|_| unavailable())?;
                native_text(&index.definition)?;
                let name = index.name.clone();
                table.indexes.push(index);
                name
            }
            _ => return Err(unavailable()),
        };
        identifier(&name).map_err(|_| unavailable())?;
        if ordinal == 0 {
            names.clear();
        }
        if !names.insert(name) {
            return Err(unavailable());
        }
    }
    if entries != receipt.definition_count
        || expected.values().any(|(i, s)| {
            let t = &content.tables[*i];
            (t.columns.len(), t.keys.len(), t.indexes.len())
                != (
                    s.column_count as usize,
                    s.key_count as usize,
                    s.index_count as usize,
                )
        })
    {
        return Err(unavailable());
    }
    if serde_json::to_vec(&content)
        .map_err(|_| unavailable())?
        .len()
        > BYTE_LIMIT
        || fingerprint(&content).map_err(|_| unavailable())? != receipt.fingerprint
    {
        return Err(unavailable());
    }
    Ok(content)
}

fn native_text(s: &str) -> Result<()> {
    if s.is_empty() || s.len() > FIELD_LIMIT as usize || s.contains('\0') {
        return Err(unavailable());
    }
    Ok(())
}

impl Snapshots {
    pub(super) async fn with_comparison<T: Send + 'static>(
        &self,
        reference: String,
        target: String,
        project: impl FnOnce(&Comparison, &Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.with_saved_pair(reference, target, move |pair, db| {
            project(&pair.comparison, db)
        })
        .await
    }

    pub(super) async fn with_saved_pair<T: Send + 'static>(
        &self,
        reference: String,
        target: String,
        project: impl FnOnce(&Cached, &Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let reference_id = uuid(&reference)?;
        let target_id = uuid(&target)?;
        if reference_id == target_id {
            return Err(invalid("Choose two distinct saved captures."));
        }
        let cache = self.comparison.clone();
        self.local()?
            .call(move |db| {
                let transaction = db.transaction().map_err(|_| storage())?;
                let version = Version {
                    reference: reference_id,
                    target: target_id,
                    external_changes: transaction
                        .pragma_query_value(None, "data_version", |row| row.get(0))
                        .map_err(|_| storage())?,
                    local_changes: transaction.total_changes(),
                };
                let mut cache = cache.lock().map_err(|_| storage())?;
                if let Some(cached) = cache.as_ref().filter(|v| v.version == version) {
                    return project(cached, &transaction);
                }
                // At most one pair stays resident, including while a new pair is being loaded.
                *cache = None;
                let l = read_receipt(&transaction, reference_id)?;
                let r = read_receipt(&transaction, target_id)?;
                if l.schema != r.schema {
                    return Err(invalid("Choose captures with the same exact schema name."));
                }
                let left = read_content(&transaction, &l)?;
                let right = read_content(&transaction, &r)?;
                let comparison =
                    Comparison::new(reference, target, left, right).ok_or_else(unavailable)?;
                let cached = cache.insert(Cached {
                    version,
                    comparison,
                    reference: l,
                    target: r,
                    plan: OnceLock::new(),
                    newer: OnceLock::new(),
                });
                project(cached, &transaction)
            })
            .await
    }
}

#[tauri::command]
pub(crate) async fn snapshot_compare_page(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
    filter: Option<ComparisonClass>,
    offset: u32,
) -> Result<ComparisonPage> {
    crate::usage_statistics::opened(
        snapshots
            .with_comparison(reference_id, target_id, move |pair, _| {
                Ok(pair.page(filter, offset))
            })
            .await,
        datastratum_core::UsageFeature::SchemaComparison,
        datastratum_core::UsageEngine::Postgresql,
    )
}

#[tauri::command]
pub(crate) async fn snapshot_compare_detail(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
    object: ComparisonObject,
) -> Result<ComparisonDetail> {
    identifier(&object.table)?;
    identifier(&object.name)?;
    snapshots
        .with_comparison(reference_id, target_id, move |pair, _| {
            pair.detail(&object)
                .ok_or_else(|| invalid("That object is not an observation in this capture pair."))
        })
        .await
}

#[cfg(test)]
mod tests;
