use super::{KeyBrowser, audit_fault};
use crate::database_discovery::names_page;
use datastratum_activity::Action;
use datastratum_core::{ConnectionDiscoveryPage, OperationState};

impl KeyBrowser {
    pub(crate) async fn discover_databases(
        &self,
        session_id: &str,
        after: Option<&str>,
    ) -> Result<ConnectionDiscoveryPage, String> {
        let after = after
            .map(datastratum_profiles::logical_database)
            .transpose()
            .map_err(
                |_| "The logical database page cursor is invalid. Refresh the database list.",
            )?;
        let mut session = self
            .current(session_id)
            .await
            .map_err(|error| error.message)?;
        let session = &mut *session;
        session
            .source
            .begin(&mut session.audit, Action::Metadata)
            .await
            .map_err(|error| error.message)?;
        let result = session.client.discover_databases(after).await;
        let state = if result.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let recorded = session.audit.finish(state).await.map_err(audit_fault);
        session
            .source
            .verify()
            .await
            .map_err(|error| error.message)?;
        let discovery = result.map_err(|error| session.native_error(error).message)?;
        recorded.map_err(|error| error.message)?;
        let mut page = names_page(
            discovery
                .indexes
                .into_iter()
                .map(|index| index.to_string())
                .collect(),
        );
        page.limited = discovery.limitation.is_some();
        page.message = discovery.limitation;
        Ok(page)
    }
}
