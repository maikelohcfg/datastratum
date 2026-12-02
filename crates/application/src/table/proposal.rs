//! Resolve an operator's grid selection from native row and column handles.
use super::{TableDataError, TableTab};
use datastratum_core::Value;
use datastratum_postgres::{row_proposal::Cell, table::RowIdentity};
use uuid::Uuid;

pub struct SelectedCell {
    pub cell: Cell,
    pub identity: RowIdentity,
    pub key_attnum: i16,
    pub expected: String,
}

impl TableTab {
    pub async fn proposal_cell(
        &self,
        row_id: Uuid,
        column: i16,
    ) -> Result<SelectedCell, TableDataError> {
        self.owner.check().await?;
        let inner = self.inner.lock().await;
        self.progress.lock().expect("table progress").idle()?;
        if inner.native.is_none()
            || inner.uncertain_write
            || inner.entries.iter().any(|entry| entry.id == row_id)
        {
            return Err(TableDataError::Stale);
        }
        let row = inner.rows.get(&row_id).ok_or(TableDataError::Stale)?;
        let identity = row.identity.as_ref().ok_or(TableDataError::ReadOnly)?;
        let key = self
            .table
            .key
            .as_ref()
            .filter(|key| key.primary)
            .ok_or(TableDataError::ReadOnly)?;
        let [key_num] = key.columns.as_slice() else {
            return Err(TableDataError::ReadOnly);
        };
        let key_column = self
            .table
            .column(*key_num)
            .filter(|c| c.type_oid == 20 && c.selectable)
            .ok_or(TableDataError::ReadOnly)?;
        let (position, field) = self
            .table
            .visible_columns()
            .enumerate()
            .find(|(_, c)| {
                c.attnum == column
                    && c.type_oid == 25
                    && !c.nullable
                    && !c.generated
                    && c.attnum != *key_num
            })
            .ok_or(TableDataError::ReadOnly)?;
        let Some(Value::Text(expected)) = row.values.get(position) else {
            return Err(TableDataError::Invalid);
        };
        if expected.len() > 256 {
            return Err(TableDataError::Limit);
        }
        let [value] = identity.key.as_slice() else {
            return Err(TableDataError::ReadOnly);
        };
        Ok(SelectedCell {
            cell: Cell {
                schema: self.table.schema.clone(),
                table: self.table.name.clone(),
                key_column: key_column.name.clone(),
                column: field.name.clone(),
                key: value.parse().map_err(|_| TableDataError::Invalid)?,
            },
            identity: identity.clone(),
            key_attnum: *key_num,
            expected: expected.clone(),
        })
    }
}
