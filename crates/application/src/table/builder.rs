use super::*;
use datastratum_core::{
    BuilderColumnInfo, BuilderJoinPair, BuilderMetadata, BuilderPreview, BuilderQuery,
    BuilderRelationInfo, BuilderRelationship,
};

// Retain only catalog descriptors. Query drafts and filter values stay with their author.
const MAX_CATALOGS: usize = 4;

impl TableTab {
    pub async fn builder_metadata(
        self: &Arc<Self>,
        foreign_key: Option<u32>,
        refresh: bool,
    ) -> Result<BuilderMetadata, TableDataError> {
        let active = Active::begin(&self.progress, Uuid::new_v4())?;
        let tab = self.clone();
        tokio::spawn(async move {
            let mut inner = tab.inner.lock().await;
            let source = inner
                .builder_catalogs
                .back()
                .map_or(&tab.table, |(_, catalog)| catalog.source())
                .clone();
            let catalog = tab
                .read_builder_catalog(&mut inner, active, None, async |session| {
                    let source = if refresh {
                        tab.table.reload_builder_source(session).await?
                    } else {
                        source
                    };
                    source.builder_catalog(session, foreign_key).await
                })
                .await?;
            let id = Uuid::new_v4();
            let metadata = tab.builder_info(id, &catalog)?;
            if inner.builder_catalogs.len() == MAX_CATALOGS {
                inner.builder_catalogs.pop_front();
            }
            inner.builder_catalogs.push_back((id, Arc::new(catalog)));
            Ok(metadata)
        })
        .await
        .map_err(|_| TableDataError::Worker)?
    }

    pub async fn builder_preview(
        self: &Arc<Self>,
        catalog_id: Uuid,
        query: BuilderQuery,
    ) -> Result<BuilderPreview, TableDataError> {
        let active = Active::begin(&self.progress, Uuid::new_v4())?;
        let tab = self.clone();
        tokio::spawn(async move {
            let mut inner = tab.inner.lock().await;
            let (catalog, preview) = draft(&inner, catalog_id, &query)?;
            tab.read_builder_catalog(&mut inner, active, None, async |session| {
                catalog.verify(session).await
            })
            .await?;
            Ok(preview)
        })
        .await
        .map_err(|_| TableDataError::Worker)?
    }

    /// Validate on the very connection that will own the editable SQL draft.
    /// No user statement is prepared or executed during handoff.
    pub async fn builder_handoff(
        self: &Arc<Self>,
        catalog_id: Uuid,
        query: BuilderQuery,
        mut fresh: Session,
    ) -> Result<(Session, Arc<BuilderCatalog>, String), TableDataError> {
        let active = Active::begin(&self.progress, Uuid::new_v4())?;
        let tab = self.clone();
        tokio::spawn(async move {
            let mut inner = tab.inner.lock().await;
            let (catalog, preview) = draft(&inner, catalog_id, &query)?;
            tab.read_builder_catalog(&mut inner, active, Some(&mut fresh), async |session| {
                catalog.verify(session).await
            })
            .await?;
            Ok((fresh, catalog, preview.sql))
        })
        .await
        .map_err(|_| TableDataError::Worker)?
    }

    async fn read_builder_catalog<T>(
        &self,
        inner: &mut Inner,
        mut active: Active,
        fresh: Option<&mut Session>,
        read: impl AsyncFnOnce(&mut Session) -> Result<T, TableError>,
    ) -> Result<T, TableDataError> {
        self.owner.check().await?;
        self.flush(inner).await?;
        if inner.ended || inner.uncertain_write || self.closing() {
            return Err(TableDataError::Closed);
        }
        let tab_session = inner.native.as_mut().ok_or(TableDataError::Closed)?;
        if tab_session.transaction_status() != TransactionStatus::Idle {
            return Err(TableDataError::Closed);
        }
        let on_tab = fresh.is_none();
        let session = fresh.unwrap_or(tab_session);
        self.audit_start(active.id, Action::Metadata).await?;
        let result = tokio::select! {
            biased;
            _ = active.stop.wait_for(|stop| *stop) => Err(TableDataError::Interrupted),
            result = tokio::time::timeout(Duration::from_secs(30), read(session)) => {
                result.map_err(|_| TableDataError::Interrupted).and_then(|r| r.map_err(Into::into))
            }
        };
        let state = match &result {
            Ok(_) => OperationState::Completed,
            Err(TableDataError::Interrupted) => OperationState::Cancelled,
            Err(_) => OperationState::Failed,
        };
        if on_tab
            && (matches!(result, Err(TableDataError::Interrupted))
                || session.transaction_status() != TransactionStatus::Idle)
        {
            inner.retire_native(self.closing());
            inner.builder_catalogs.clear();
        }
        inner.pending = Some(ObservedTerminal {
            id: active.id,
            state,
            affected: None,
        });
        self.flush(inner).await?;
        self.owner.check().await?;
        if self.closing() {
            return Err(TableDataError::Closed);
        }
        result
    }

    fn builder_info(
        &self,
        id: Uuid,
        catalog: &BuilderCatalog,
    ) -> Result<BuilderMetadata, TableDataError> {
        let source = catalog.source();
        let relationships = catalog
            .relationships()
            .map(|key| {
                let columns = key
                    .columns
                    .iter()
                    .map(|pair| {
                        let column = source.column(pair.source).ok_or(TableError::Catalog)?;
                        Ok(BuilderJoinPair {
                            source: pair.source,
                            target: pair.target,
                            source_name: column.name.clone(),
                            target_name: pair.target_name.clone(),
                        })
                    })
                    .collect::<Result<_, TableError>>()?;
                Ok(BuilderRelationship {
                    id: key.oid,
                    name: key.name.clone(),
                    target_schema: key.target_schema.clone(),
                    target_table: key.target_name.clone(),
                    columns,
                })
            })
            .collect::<Result<_, TableError>>()?;
        Ok(BuilderMetadata {
            catalog_id: id.to_string(),
            source_tab_id: self.id().to_string(),
            connection_id: self.owner.connection.to_string(),
            connection_revision: self.owner.revision,
            database: source.database_name().to_owned(),
            role: source.role.clone(),
            source: relation(source),
            target: catalog.target().map(relation),
            relationships,
            foreign_key: catalog.foreign_key().map(|fk| fk.oid),
        })
    }
}

fn draft(
    inner: &Inner,
    id: Uuid,
    query: &BuilderQuery,
) -> Result<(Arc<BuilderCatalog>, BuilderPreview), TableDataError> {
    let (_, catalog) = inner
        .builder_catalogs
        .iter()
        .find(|(known, _)| *known == id)
        .ok_or(TableDataError::BuilderExpired)?;
    Ok((catalog.clone(), catalog.preview(query)?))
}

fn relation(table: &Table) -> BuilderRelationInfo {
    BuilderRelationInfo {
        schema: table.schema.clone(),
        name: table.name.clone(),
        columns: table
            .visible_columns()
            .map(|column| BuilderColumnInfo {
                number: column.attnum,
                name: column.name.clone(),
                native_type: column.native_type.clone(),
                nullable: column.nullable,
                comparable: column.comparable(),
                aggregates: BuilderCatalog::aggregates(column),
            })
            .collect(),
    }
}
