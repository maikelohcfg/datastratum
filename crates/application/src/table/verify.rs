use super::*;
use datastratum_core::{TableEditAction, TableObservation, TableVerification};
use datastratum_postgres::table::VerificationKey;

type Lookup = (Uuid, &'static str, Option<VerificationKey>);

impl Entry {
    fn verification(&self, table: &Table) -> Result<Vec<Lookup>, TableDataError> {
        let fields: Vec<_> = self
            .fields
            .iter()
            .map(|f| (f.column, f.value.clone()))
            .collect();
        if self.action == TableEditAction::Insert {
            let key = table.insert_verification_key(&fields)?;
            let label = if key.is_some() {
                "Reviewed insert key"
            } else {
                "The insert used a generated or unspecified key"
            };
            return Ok(vec![(self.id, label, key)]);
        }
        let original = self
            .original
            .as_ref()
            .and_then(|r| r.identity.as_ref())
            .ok_or(TableDataError::ReadOnly)?;
        let mut lookups = vec![(
            self.id,
            "Original key",
            Some(table.verification_key(original)?),
        )];
        let key = table.key.as_ref().ok_or(TableDataError::ReadOnly)?;
        if fields.iter().any(|(c, _)| key.columns.contains(c)) {
            let expected: Vec<_> = key
                .columns
                .iter()
                .zip(&original.key)
                .map(|(c, v)| {
                    (
                        *c,
                        fields
                            .iter()
                            .find(|(n, _)| n == c)
                            .map_or_else(|| Some(v.clone()), |(_, value)| value.clone()),
                    )
                })
                .collect();
            lookups.push((
                self.id,
                "Reviewed replacement key",
                table.insert_verification_key(&expected)?,
            ));
        }
        Ok(lookups)
    }
}

impl TableTab {
    /// Read-only observations on a new session never settle or retry the original COMMIT.
    pub async fn verify(
        self: &Arc<Self>,
        review: Uuid,
        fresh: &Arc<TableTab>,
    ) -> Result<TableVerification, TableDataError> {
        if self.id() == fresh.id()
            || self.owner.connection != fresh.owner.connection
            || self.owner.revision != fresh.owner.revision
        {
            return Err(TableDataError::Target);
        }
        let source_read = Active::begin(&self.progress, Uuid::new_v4())?;
        if self
            .receipt(review)
            .is_none_or(|r| r.state != TableApplyState::CommitUnknown)
        {
            return Err(TableDataError::Stale);
        }
        let fresh_read = Active::begin(&fresh.progress, Uuid::new_v4())?;
        let source = self.clone();
        let fresh = fresh.clone();
        tokio::spawn(async move {
            source
                .observe(review, &fresh, source_read, fresh_read)
                .await
        })
        .await
        .map_err(|_| TableDataError::Worker)?
    }

    async fn observe(
        &self,
        review: Uuid,
        fresh: &Self,
        mut source_read: Active,
        mut fresh_read: Active,
    ) -> Result<TableVerification, TableDataError> {
        self.owner.check().await?;
        let lookups = {
            let inner = self.inner.lock().await;
            inner
                .entries
                .iter()
                .map(|entry| entry.verification(&self.table))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        };
        fresh.owner.check().await?;
        let mut inner = fresh.inner.lock().await;
        fresh.flush(&mut inner).await?;
        let native = inner.native.as_mut().ok_or(TableDataError::Closed)?;
        fresh
            .audit_start(fresh_read.id, Action::TableBrowse)
            .await?;
        let observed = async {
            self.table
                .verify_fresh_relation(&fresh.table, native)
                .await?;
            let mut out = vec![];
            let mut budget = 1024 * 1024usize;
            for (id, label, key) in lookups {
                let checked = key.is_some();
                let current = match key {
                    None => None,
                    Some(k) => {
                        fresh.owner.check().await?;
                        k.current(&fresh.table, native).await?.map(|row| row.values)
                    }
                };
                if let Some(row) = &current {
                    budget = budget
                        .checked_sub(row.iter().map(draft::value_bytes).sum())
                        .ok_or(TableDataError::Limit)?;
                }
                out.push(TableObservation {
                    change_id: id.to_string(),
                    key_description: label.into(),
                    checked,
                    current,
                });
            }
            Ok(TableVerification {
                review_id: review.to_string(),
                session_id: fresh.id().to_string(),
                observations: out,
            })
        };
        let result = tokio::select! { biased;
            _ = source_read.stop.wait_for(|v| *v) => Err(TableDataError::Interrupted),
            _ = fresh_read.stop.wait_for(|v| *v) => Err(TableDataError::Interrupted),
            result = tokio::time::timeout(Duration::from_secs(60),observed) => result.unwrap_or(Err(TableDataError::Interrupted)),
        };
        inner.pending = Some(ObservedTerminal {
            id: fresh_read.id,
            state: if result.is_ok() {
                OperationState::Completed
            } else {
                OperationState::Failed
            },
            affected: None,
        });
        fresh.flush(&mut inner).await?;
        fresh.owner.check().await?;
        self.owner.check().await?;
        result
    }
}
