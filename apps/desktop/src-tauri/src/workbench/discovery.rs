use super::{CATALOG_EXPIRED, State, Workbench};
use crate::database_discovery::{NAME_PAGE_SIZE, STALE, limited, names_page, validate_cursor};
use datastratum_activity::Action;
use datastratum_application::Error as ApplicationError;
use datastratum_core::{
    ConnectionDiscoveryPage, MysqlCatalogErrorKind as MysqlErrorKind, OperationState,
};
use datastratum_postgres::Error as PostgresError;

impl Workbench {
    pub(crate) async fn discover_relational(
        &self,
        session_id: &str,
        after: Option<&str>,
        schemas: bool,
    ) -> Result<ConnectionDiscoveryPage, String> {
        let mut state = self.state.lock().await;
        self.check_saved_source(&mut state).await?;
        if let State::SqlServer(connection) = &mut *state
            && session_id == connection.target.session_id
        {
            validate_cursor(after, 512)?;
            let current = connection.target.database.clone();
            connection.audit.begin(Action::Metadata).await.map_err(
                |_| "The local activity journal is unavailable for SQL Server discovery.",
            )?;
            let size = NAME_PAGE_SIZE as u16;
            let result = if schemas {
                connection.client.discover_schemas(after, size).await
            } else {
                connection.client.discover_databases(after, size).await
            };
            let recorded = connection
                .audit
                .finish(if result.is_ok() {
                    OperationState::Completed
                } else {
                    OperationState::Failed
                })
                .await;
            let closed = !connection.client.is_open();
            self.check_saved_source(&mut state).await?;
            if !matches!(&*state, State::SqlServer(c) if c.target.session_id == session_id) {
                return Err(STALE.into());
            }
            if closed {
                self.end_closed_session(&mut state, false).await;
            }
            recorded
                .map_err(|_| "The local activity journal could not record SQL Server discovery.")?;
            return match result {
                Ok(names) => Ok(names_page(names)),
                Err(error) if !schemas && matches!(error.number, Some(229 | 297 | 300 | 916)) => {
                    Ok(limited(&current, after, error.to_string()))
                }
                Err(error) => Err(error.to_string()),
            };
        }
        if let State::Mysql(connection) = &mut *state
            && !schemas
            && session_id == connection.target.session_id
        {
            validate_cursor(after, 256)?;
            let current = connection.target.database.clone();
            connection
                .audit
                .begin(Action::Metadata)
                .await
                .map_err(|_| "The local activity journal is unavailable for database discovery.")?;
            let read = connection.client.discover_databases(after).await;
            let result = connection.finish_catalog(read).await;
            let current_revision = self.check_saved_source(&mut state).await;
            if !matches!(&*state, State::Mysql(c) if c.target.session_id == session_id) {
                return Err(STALE.into());
            }
            if result
                .as_ref()
                .is_err_and(|error| error.kind == MysqlErrorKind::Closed)
            {
                self.end_closed_session(&mut state, false).await;
            }
            current_revision?;
            return match result {
                Ok(names) => Ok(names_page(names)),
                Err(error) => {
                    let mut message = error.message;
                    if let Some(code) = error.code {
                        message.push_str(&format!(" Server code {code}."));
                    }
                    if let Some(sqlstate) = error.sqlstate {
                        message.push_str(&format!(" SQLSTATE {sqlstate}."));
                    }
                    if error.kind == MysqlErrorKind::Denied {
                        Ok(limited(&current, after, message))
                    } else {
                        Err(message)
                    }
                }
            };
        }
        if !matches!(&*state, State::Connected(c) if !c.target.environment_launched && session_id == c.target.session_id)
        {
            return Err(STALE.into());
        }
        validate_cursor(after, 63)?;
        self.reopen_catalog(&mut state).await?;
        let State::Connected(connection) = &mut *state else {
            return Err(STALE.into());
        };
        let (current, result) = if schemas {
            let result = connection
                .metadata
                .snapshot_schemas(after)
                .await
                .map(|page| ConnectionDiscoveryPage {
                    names: page.names,
                    next: page.next_after,
                    limited: false,
                    message: None,
                });
            (connection.target.schema.clone(), result)
        } else {
            let result = connection
                .metadata
                .discover_databases(after)
                .await
                .map(names_page);
            (connection.target.database.clone(), result)
        };
        if connection.metadata.expired() {
            return Err(CATALOG_EXPIRED.into());
        }
        self.finish_metadata_read(&mut state).await?;
        match result {
            Err(ApplicationError::Database(error))
                if matches!(&error, PostgresError::Database { sqlstate, .. }
                    if matches!(sqlstate.as_str(), "42501" | "0A000")) =>
            {
                Ok(limited(&current, after, error.to_string()))
            }
            result => result.map_err(|error| error.to_string()),
        }
    }
}
