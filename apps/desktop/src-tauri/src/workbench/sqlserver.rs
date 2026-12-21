use super::{Profiles, State, Workbench};
use crate::{activity::journal, sqlserver::SqlServer};
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{ProfileEnvironment, ProfileFields, WorkbenchContext, WorkbenchTarget};
use datastratum_sqlserver::{Identity, Session};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct SavedSqlServer {
    pub(crate) profiles: Profiles,
    pub(crate) owner: (Uuid, u32),
    pub(crate) catalog: Uuid,
    pub(crate) identity: Identity,
    encrypted: bool,
    current: Arc<AtomicBool>,
    /// The saved connection was classified Production when this session was
    /// opened, as PostgreSQL and MySQL sessions record it in their target.
    pub(crate) production: bool,
}

impl SavedSqlServer {
    pub(crate) fn check(&self) -> Result<(), String> {
        if !self.current.load(Ordering::Acquire) {
            return Err("This SQL Server connection is no longer active.".into());
        }
        self.profiles.check_open_revision(self.owner)
    }

    pub(crate) async fn open(&self) -> Result<Session, String> {
        self.check()?;
        let owner = self.owner;
        let database = self.identity.database.clone();
        let material = self
            .profiles
            .run(move |registry| registry.saved_material_for_database(owner, &database))
            .await?;
        let session =
            material
                .connect_sqlserver()
                .await
                .map_err(|check| match check.server_code {
                    Some(code) => format!("{} (SQL Server number {code})", check.message),
                    None => check.message,
                })?;
        let identity = session.identity();
        if identity.database != self.identity.database
            || identity.login != self.identity.login
            || identity.database_user != self.identity.database_user
            || identity.version != self.identity.version
            || identity.edition != self.identity.edition
        {
            return Err("The new SQL Server session has a different target identity. Reconnect the saved profile before opening another session.".into());
        }
        if session.encrypted() != self.encrypted {
            return Err("SQL Server negotiated a different database transport. Reconnect the saved profile before opening a new session.".into());
        }
        self.check()?;
        Ok(session)
    }
}

pub(super) struct SqlServerSession {
    pub(super) client: Session,
    pub(super) target: WorkbenchTarget,
    pub(super) source: SavedSqlServer,
    pub(super) audit: ReadActivity,
    registry: Option<SqlServer>,
}

impl SqlServerSession {
    pub(super) async fn close(mut self) -> Result<(), String> {
        self.source.current.store(false, Ordering::Release);
        let tabs = async {
            match self.registry {
                Some(registry) => registry.release_catalog(self.source.catalog).await,
                None => Ok(()),
            }
        };
        let (tabs, native, audit) = tokio::join!(tabs, self.client.close(), self.audit.close());
        tabs?;
        native.map_err(|_| "The SQL Server catalog did not confirm closure.")?;
        audit.map_err(|_| "The local SQL Server session could not be retired.".into())
    }
}

impl Workbench {
    pub(crate) async fn sqlserver_catalog<T>(
        &self,
        catalog: Uuid,
        read: impl AsyncFnOnce(&mut Session) -> Result<T, datastratum_sqlserver::Error>,
    ) -> Result<T, String> {
        let mut state = self.state.lock().await;
        self.check_saved_source(&mut state).await?;
        let State::SqlServer(connection) = &mut *state else {
            return Err("This workspace has no active SQL Server connection.".into());
        };
        if connection.source.catalog != catalog {
            return Err("The SQL Server catalog session changed.".into());
        }
        connection
            .audit
            .begin(datastratum_activity::Action::Metadata)
            .await
            .map_err(|_| "The local activity journal is unavailable for SQL Server discovery.")?;
        let result = read(&mut connection.client).await;
        let closed = !connection.client.is_open();
        connection
            .audit
            .finish(if result.is_ok() {
                datastratum_core::OperationState::Completed
            } else {
                datastratum_core::OperationState::Failed
            })
            .await
            .map_err(|_| "The local activity journal could not record SQL Server discovery.")?;
        self.check_saved_source(&mut state).await?;
        if !matches!(&*state, State::SqlServer(c) if c.source.catalog == catalog) {
            return Err("The SQL Server catalog session changed.".into());
        }
        if closed {
            self.end_closed_session(&mut state, false).await;
        }
        result.map_err(|error| error.to_string())
    }

    pub(crate) async fn connect_sqlserver(
        &self,
        client: Session,
        owner: (Uuid, u32),
        fields: ProfileFields,
        profiles: &Profiles,
    ) -> Result<WorkbenchContext, String> {
        let mut state = self.state.lock().await;
        if matches!(
            *state,
            State::Connected(_)
                | State::Mysql(_)
                | State::SqlServer(_)
                | State::Sqlite(_)
                | State::Duckdb(_)
                | State::Analytics(_)
                | State::Pending
        ) {
            return Err("Disconnect the active database session first.".into());
        }
        let host =
            datastratum_profiles::canonical_host(&fields.host).ok_or("Invalid database host.")?;
        let audit = ReadActivity::open(journal(profiles.directory()).await?, owner.0, owner.1)
            .await
            .map_err(|_| "Could not register the local SQL Server session.")?;
        let identity = client.identity().clone();
        crate::usage_statistics::connected(
            datastratum_core::UsageEngine::Sqlserver,
            Some(&identity.version),
        );
        let encrypted = client.encrypted();
        let catalog = audit.session_id();
        let transport = crate::profile_network::sqlserver::transport(&client, fields.ssh.is_some());
        let target = WorkbenchTarget {
            connection_id: owner.0.to_string(),
            connection_revision: owner.1,
            environment_launched: false,
            session_id: catalog.to_string(),
            connection_name: fields.name,
            environment: match fields.environment {
                ProfileEnvironment::Development => "Development",
                ProfileEnvironment::Staging => "Staging",
                ProfileEnvironment::Production => "Production",
            }
            .into(),
            database: identity.database.clone(),
            schema: String::new(),
            host,
            port: fields.port,
            engine: format!("SQL Server {} · {transport}", identity.version),
            transaction: "Idle".into(),
            key_username: None,
            mysql_username: None,
            mysql_identity: None,
        };
        let session = SqlServerSession {
            client,
            target: target.clone(),
            source: SavedSqlServer {
                profiles: profiles.clone(),
                owner,
                catalog,
                identity,
                encrypted,
                current: Arc::new(AtomicBool::new(true)),
                production: target.environment == "Production",
            },
            audit,
            registry: None,
        };
        if let Err(stale) = profiles
            .run(move |registry| registry.check_revision(owner))
            .await
        {
            let _ = session.close().await;
            return Err(stale);
        }
        self.duck_choices.lock().await.reset();
        *state = State::SqlServer(Box::new(session));
        Ok(WorkbenchContext::Connected {
            target: Box::new(target),
        })
    }

    pub(crate) async fn sqlserver_source(
        &self,
        catalog: Uuid,
        registry: &SqlServer,
    ) -> Result<SavedSqlServer, String> {
        let mut state = self.state.lock().await;
        self.check_saved_source(&mut state).await?;
        let State::SqlServer(session) = &mut *state else {
            return Err("This workspace has no active SQL Server connection.".into());
        };
        if session.source.catalog != catalog {
            return Err("The SQL Server catalog session changed.".into());
        }
        session.registry = Some(registry.clone());
        Ok(session.source.clone())
    }
}
