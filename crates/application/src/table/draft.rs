use super::*;
use datastratum_core::{TableEditAction, TableEditRequest, TableFieldEdit, TableStagedChange};
use datastratum_postgres::table::changes::{
    Change, FieldEdit, MAX_CHANGES, MAX_FIELDS_PER_CHANGE, MAX_REVIEW_BYTES, MAX_VALUE_BYTES,
};

#[derive(Clone)]
pub(super) struct Entry {
    pub id: Uuid,
    pub(super) action: TableEditAction,
    pub(super) fields: Vec<TableFieldEdit>,
    pub original: Option<Arc<TableRow>>,
    default_values: bool,
}

impl Entry {
    fn native(&self, table: &Table) -> Result<Change, TableDataError> {
        let fields = self
            .fields
            .iter()
            .map(|field| {
                let column = table
                    .column(field.column)
                    .filter(|c| c.selectable)
                    .ok_or(TableDataError::Invalid)?;
                Ok(FieldEdit {
                    column: column.name.clone(),
                    value: field.value.clone(),
                })
            })
            .collect::<Result<Vec<_>, TableDataError>>()?;
        let identity = || {
            self.original
                .as_ref()
                .and_then(|row| row.identity.clone())
                .ok_or(TableDataError::ReadOnly)
        };
        Ok(match self.action {
            TableEditAction::Insert => Change::Insert {
                fields,
                default_values: self.default_values,
            },
            TableEditAction::Update => Change::Update {
                fields,
                original: identity()?,
            },
            TableEditAction::Delete => Change::Delete {
                original: identity()?,
            },
        })
    }

    fn view(&self) -> TableStagedChange {
        TableStagedChange {
            id: self.id.to_string(),
            action: self.action,
            fields: self.fields.clone(),
            original: self.original.as_ref().map(|row| row.values.clone()),
            default_values: self.default_values,
        }
    }
}

impl Inner {
    pub(super) fn draft(&self) -> TableDraft {
        TableDraft {
            version: self.version,
            changes: self.entries.iter().map(Entry::view).collect(),
        }
    }

    fn original(&self, row: Uuid) -> Result<Arc<TableRow>, TableDataError> {
        self.entries
            .iter()
            .find(|entry| entry.id == row)
            .and_then(|entry| entry.original.clone())
            .or_else(|| self.rows.get(&row).cloned())
            .ok_or(TableDataError::Stale)
    }

    fn edit(&self, request: TableEditRequest) -> Result<Entry, TableDataError> {
        let uuid = |s: &str| Uuid::parse_str(s).map_err(|_| TableDataError::Invalid);
        let (id, action, fields, default_values, original) = match request {
            TableEditRequest::Insert {
                change_id,
                fields,
                default_values,
            } => {
                let id = uuid(&change_id)?;
                if self.rows.contains_key(&id)
                    || self
                        .entries
                        .iter()
                        .any(|e| e.id == id && e.original.is_some())
                {
                    return Err(TableDataError::Invalid);
                }
                (id, TableEditAction::Insert, fields, default_values, None)
            }
            TableEditRequest::Update { row_id, fields } => {
                let id = uuid(&row_id)?;
                (
                    id,
                    TableEditAction::Update,
                    fields,
                    false,
                    Some(self.original(id)?),
                )
            }
            TableEditRequest::Delete { row_id } => {
                let id = uuid(&row_id)?;
                (
                    id,
                    TableEditAction::Delete,
                    vec![],
                    false,
                    Some(self.original(id)?),
                )
            }
        };
        if fields.len() > MAX_FIELDS_PER_CHANGE
            || fields
                .iter()
                .any(|f| f.value.as_ref().is_some_and(|v| v.len() > MAX_VALUE_BYTES))
        {
            return Err(TableDataError::Limit);
        }
        Ok(Entry {
            id,
            action,
            fields,
            original,
            default_values,
        })
    }

    fn replace(&mut self, entries: Vec<Entry>) -> Result<TableDraft, TableDataError> {
        self.version = self.version.checked_add(1).ok_or(TableDataError::Limit)?;
        self.entries = entries;
        self.review = None;
        self.conflict = None;
        Ok(self.draft())
    }

    fn prepare(&self, table: &Table, entries: &[Entry]) -> Result<PreparedChanges, TableDataError> {
        let native = self.native.as_ref().ok_or(TableDataError::Closed)?;
        let batch = entries
            .iter()
            .map(|e| e.native(table))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(changes::prepare(native, table, batch)?)
    }
}

impl TableTab {
    pub async fn draft(&self) -> TableDraft {
        self.inner.lock().await.draft()
    }

    /// Only an explicit resolution may replace the captured original used by a guard.
    pub async fn rebase(&self, version: u32, review: Uuid) -> Result<TableDraft, TableDataError> {
        let mut inner = self.editable(version).await?;
        let (_, change, current) = inner
            .conflict
            .as_ref()
            .filter(|c| c.0 == review)
            .ok_or(TableDataError::Stale)?;
        let mut entries = inner.entries.clone();
        let entry = entries
            .iter_mut()
            .find(|e| e.id == *change)
            .ok_or(TableDataError::Stale)?;
        entry.original = Some(current.clone());
        inner.prepare(&self.table, &entries)?;
        inner.replace(entries)
    }

    pub async fn stage(
        &self,
        version: u32,
        edit: TableEditRequest,
    ) -> Result<TableDraft, TableDataError> {
        self.stage_many(version, vec![edit]).await
    }

    pub async fn stage_many(
        &self,
        version: u32,
        edits: Vec<TableEditRequest>,
    ) -> Result<TableDraft, TableDataError> {
        if edits.is_empty() || edits.len() > MAX_CHANGES {
            return Err(TableDataError::Limit);
        }
        let mut inner = self.editable(version).await?;
        let mut entries = inner.entries.clone();
        for edit in edits {
            let entry = inner.edit(edit)?;
            if let Some(old) = entries.iter_mut().find(|e| e.id == entry.id) {
                *old = entry;
            } else {
                entries.push(entry);
            }
        }
        if entries.len() > MAX_CHANGES {
            return Err(TableDataError::Limit);
        }
        // Limit the originals retained across pages as well as the edited values.
        let mut budget = MAX_REVIEW_BYTES;
        for e in &entries {
            let original = e
                .original
                .as_ref()
                .map_or(0, |r| r.values.iter().map(value_bytes).sum());
            let fields: usize = e
                .fields
                .iter()
                .map(|f| f.value.as_ref().map_or(1, String::len))
                .sum();
            budget = budget
                .checked_sub(original + fields)
                .ok_or(TableDataError::Limit)?;
        }
        inner.prepare(&self.table, &entries)?;
        inner.replace(entries)
    }

    pub async fn discard(
        &self,
        version: u32,
        change: Option<Uuid>,
    ) -> Result<TableDraft, TableDataError> {
        let mut inner = self.draft_at(version).await?;
        let entries = if let Some(change) = change {
            if !inner.entries.iter().any(|e| e.id == change) {
                return Err(TableDataError::Stale);
            }
            inner
                .entries
                .iter()
                .filter(|e| e.id != change)
                .cloned()
                .collect()
        } else {
            vec![]
        };
        inner.replace(entries)
    }

    pub async fn review(&self, version: u32) -> Result<TableChangeReview, TableDataError> {
        let mut inner = self.editable(version).await?;
        if let Some(review) = &inner.review {
            return Ok(review.view.clone());
        }
        let prepared = inner.prepare(&self.table, &inner.entries)?;
        let statements = prepared
            .statements()
            .iter()
            .zip(&inner.entries)
            .map(|(statement, entry)| TableReviewStatement {
                change_id: entry.id.to_string(),
                sql: statement.sql().into(),
                parameters: statement
                    .parameters()
                    .iter()
                    .map(|p| TableReviewParameter {
                        label: p.label().into(),
                        native_type: p.native_type().into(),
                        value: p.value().map(str::to_owned),
                    })
                    .collect(),
            })
            .collect();
        let id = Uuid::new_v4();
        let view = TableChangeReview {
            id: id.to_string(),
            version,
            tab_id: self.id().to_string(),
            statements,
        };
        inner.review = Some(Review {
            id,
            view: view.clone(),
            prepared,
        });
        Ok(view)
    }
}

pub(super) fn value_bytes(v: &datastratum_core::Value) -> usize {
    use datastratum_core::Value::*;
    std::mem::size_of_val(v)
        + match v {
            Null | Bool(_) => 0,
            Int64(s) | UInt64(s) | Decimal(s) | Float(s) | Text(s) | Temporal(s) | Uuid(s)
            | Json(s) | NativeText(s) => s.len(),
            Bytes(b) | NativeBinary(b) => b.len(),
        }
}
