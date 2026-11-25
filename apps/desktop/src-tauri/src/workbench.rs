use crate::profile_network::LiveDatabase;
use crate::profiles::Profiles;
use crate::tunnel::Tunnel;
use datastratum_activity::{Actor, Journal};
use datastratum_application::connection::{ConnectionMode, connect_from_environment};
use datastratum_application::{Activity, MetadataSession};
use datastratum_core::{
    MetadataPage, ProfileEnvironment, ProfileFields, Value, WorkbenchContext, WorkbenchTarget,
};
use datastratum_postgres::{Event, PageLimits, Session, TransactionStatus};
use std::{fs, future::ready, path::PathBuf};
use tokio::sync::Mutex;
use uuid::Uuid;

pub struct Workbench {
    launch: Option<(ConnectionMode, PathBuf)>,
    state: Mutex<State>,
}

enum State {
    Disconnected,
    Pending,
    Connected(Box<Connected>),
    Failed(String),
    ProfileClosed { changed: bool },
}

struct Connected {
    target: WorkbenchTarget,
    metadata: MetadataSession,
    smoke_objects: Vec<String>,
    _tunnel: Option<Tunnel>,
    saved: Option<(Profiles, Uuid, u32)>,
}

struct Origin {
    id: Uuid,
    revision: u32,
    name: Option<String>,
    environment: String,
    host: String,
    port: u16,
    profiles: Option<Profiles>,
}

impl Workbench {
    pub fn new(pending: Option<(ConnectionMode, PathBuf)>) -> Self {
        let state = if pending.is_some() {
            State::Pending
        } else {
            State::Disconnected
        };
        Self {
            launch: pending,
            state: Mutex::new(state),
        }
    }

    pub async fn context(&self, retry: bool) -> Result<WorkbenchContext, String> {
        let mut state = self.state.lock().await;
        Self::check_saved_source(&mut state).await?;
        if let State::Connected(connection) = &*state
            && connection.metadata.transaction_status() == TransactionStatus::Unknown
        {
            Self::end_closed_session(&mut state, false).await;
        }
        if let Some((mode, directory)) = &self.launch
            && (matches!(*state, State::Pending) || retry && matches!(*state, State::Failed(_)))
        {
            *state = match Connected::open(*mode, directory.clone()).await {
                Ok(connection) => State::Connected(Box::new(connection)),
                Err(message) => State::Failed(message),
            };
        }
        match &*state {
            State::Connected(connection) => Ok(WorkbenchContext::Connected {
                target: Box::new(connection.target.clone()),
            }),
            State::Failed(message) => Err(message.clone()),
            State::ProfileClosed { changed } => {
                Ok(WorkbenchContext::ProfileClosed { changed: *changed })
            }
            _ => Ok(WorkbenchContext::Disconnected),
        }
    }

    pub async fn objects(
        &self,
        session_id: &str,
        schema: &str,
        after: Option<&str>,
        limit: u16,
        smoke: bool,
    ) -> Result<MetadataPage, String> {
        let mut state = self.state.lock().await;
        Self::check_saved_source(&mut state).await?;
        let State::Connected(connection) = &mut *state else {
            return Err("No active database session.".into());
        };
        if session_id != connection.target.session_id || schema != connection.target.schema {
            return Err("This request belongs to a different database session or schema.".into());
        }
        if !(1..=500).contains(&limit) || after.is_some_and(|s| s.len() > 63) {
            return Err("Invalid metadata page request.".into());
        }
        let result = connection
            .metadata
            .list(Actor::Desktop, schema, after, limit)
            .await;
        if let Ok(page) = &result
            && smoke
            && after.is_none()
        {
            connection.smoke_objects = page.objects.iter().map(|item| item.name.clone()).collect();
        }
        if connection.metadata.transaction_status() == TransactionStatus::Unknown {
            Self::end_closed_session(&mut state, false).await;
        } else {
            Self::check_saved_source(&mut state).await?;
            if matches!(*state, State::ProfileClosed { .. }) {
                return Err(
                    "This profile changed during the read. Reopen it before continuing.".into(),
                );
            }
        }
        result.map_err(|e| e.to_string())
    }

    pub async fn confirms_rendered_object(&self, session_id: &str, first: &str) -> bool {
        let state = self.state.lock().await;
        matches!(&*state, State::Connected(c)
            if c.target.session_id == session_id && c.smoke_objects.iter().any(|name| name == first))
    }

    pub async fn close(&self) {
        let mut state = self.state.lock().await;
        if let State::Connected(connection) = std::mem::replace(&mut *state, State::Disconnected) {
            let _ = connection.metadata.close().await;
        }
    }

    pub async fn has_active(&self, profile: Option<Uuid>) -> bool {
        let state = self.state.lock().await;
        match &*state {
            State::Connected(c) => {
                profile.is_none_or(|id| c.target.connection_id == id.to_string())
            }
            State::Pending => profile.is_none(),
            _ => false,
        }
    }

    pub async fn disconnect(&self, profile: Uuid, session: Uuid) -> Result<(), String> {
        let mut state = self.state.lock().await;
        if !matches!(&*state, State::Connected(c)
            if c.target.connection_id == profile.to_string() && c.metadata.session_id() == session)
        {
            return Err("This session is no longer active.".into());
        }
        if let State::Connected(c) = std::mem::replace(&mut *state, State::Disconnected) {
            c.metadata.close().await.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub async fn connect_saved(
        &self,
        live: LiveDatabase,
        owner: (Uuid, u32),
        fields: ProfileFields,
        profiles: &Profiles,
    ) -> Result<WorkbenchContext, String> {
        let mut state = self.state.lock().await;
        if matches!(*state, State::Pending | State::Connected(_)) {
            return Err("Disconnect the active database session first.".into());
        }
        let environment = match fields.environment {
            ProfileEnvironment::Development => "Development",
            ProfileEnvironment::Staging => "Staging",
            ProfileEnvironment::Production => "Production",
        };
        let origin = Origin {
            id: owner.0,
            revision: owner.1,
            name: Some(fields.name),
            environment: environment.into(),
            host: datastratum_profiles::canonical_host(&fields.host)
                .ok_or("Invalid database host.")?,
            port: fields.port,
            profiles: Some(profiles.clone()),
        };
        let connected = Connected::adopt(live, origin, profiles.directory()).await?;
        profiles.run(move |r| r.check_revision(owner)).await?;
        let context = WorkbenchContext::Connected {
            target: Box::new(connected.target.clone()),
        };
        *state = State::Connected(Box::new(connected));
        Ok(context)
    }

    async fn check_saved_source(state: &mut State) -> Result<(), String> {
        if let State::Connected(connected) = state
            && let Some((profiles, id, revision)) = &connected.saved
        {
            let owner = (*id, *revision);
            if !profiles.run(move |r| r.current_revision(owner)).await? {
                Self::end_closed_session(state, true).await;
            }
        }
        Ok(())
    }
    async fn end_closed_session(state: &mut State, changed: bool) {
        if let State::Connected(connection) = std::mem::replace(state, State::Disconnected) {
            *state = if connection.saved.is_some() {
                State::ProfileClosed { changed }
            } else {
                State::Failed("The database session closed.".into())
            };
            let _ = connection.metadata.close().await;
        }
    }
}

impl Connected {
    async fn open(mode: ConnectionMode, directory: PathBuf) -> Result<Self, String> {
        let (native, endpoint) = connect_from_environment(mode)
            .await
            .map_err(|e| e.to_string())?;
        let (name, environment) = match mode {
            ConnectionMode::VerifiedTls => (None, "Unclassified".into()),
            #[cfg(feature = "fixtures")]
            ConnectionMode::LoopbackFixture => {
                let label = match std::env::var("DATASTRATUM_FIXTURE_TARGET").as_deref() {
                    Ok("development") => "Development",
                    Ok("staging") => "Staging",
                    _ => "Local fixture",
                };
                (Some(label.into()), label.into())
            }
        };
        let origin = Origin {
            id: Uuid::new_v4(),
            revision: 1,
            name,
            environment,
            host: endpoint.host,
            port: endpoint.port,
            profiles: None,
        };
        Self::adopt(
            LiveDatabase {
                session: native,
                tunnel: None,
            },
            origin,
            directory,
        )
        .await
    }

    async fn adopt(live: LiveDatabase, origin: Origin, directory: PathBuf) -> Result<Self, String> {
        let mut native = live.session;
        let (database, schema, server_version) = server_identity(&mut native).await?;
        let transaction = match native.transaction_status() {
            TransactionStatus::Idle => "Idle",
            TransactionStatus::Active => "Active",
            TransactionStatus::Failed => "Failed",
            TransactionStatus::Unknown => "Unknown",
        };
        let activity = tokio::task::spawn_blocking(move || {
            let mut create = fs::DirBuilder::new();
            create.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                create.mode(0o700);
            }
            create
                .create(&directory)
                .map_err(|_| "Could not open private desktop state.")?;
            Journal::open(&directory.join("activity.sqlite"))
                .map(Activity::new)
                .map_err(|_| "Could not open the desktop activity journal.")
        })
        .await
        .map_err(|_| "The desktop activity worker stopped.")??;
        let metadata = MetadataSession::new(native, origin.id, origin.revision, activity)
            .await
            .map_err(|e| e.to_string())?;
        let target = WorkbenchTarget {
            connection_id: origin.id.to_string(),
            connection_revision: origin.revision,
            session_id: metadata.session_id().to_string(),
            connection_name: origin.name.unwrap_or_else(|| database.clone()),
            environment: origin.environment,
            database,
            schema,
            host: origin.host,
            port: origin.port,
            engine: format!("PostgreSQL {server_version}"),
            transaction: transaction.into(),
        };
        Ok(Self {
            target,
            metadata,
            smoke_objects: Vec::new(),
            _tunnel: live.tunnel,
            saved: origin
                .profiles
                .map(|registry| (registry, origin.id, origin.revision)),
        })
    }
}

async fn server_identity(native: &mut Session) -> Result<(String, String, String), String> {
    let mut identity = None;
    let sql = "SELECT current_database()::text, coalesce(current_schema()::text, ''), \
               split_part(current_setting('server_version'), ' ', 1)";
    native
        .operation()
        .map_err(|e| e.to_string())?
        .run(sql, &[], PageLimits::default(), |event| {
            if let Event::Page(page) = event
                && let [row] = page.rows.as_slice()
                && let [
                    Value::Text(database),
                    Value::Text(schema),
                    Value::Text(version),
                ] = row.as_slice()
            {
                identity = Some((database.clone(), schema.clone(), version.clone()));
            }
            ready(Ok(()))
        })
        .await
        .map_err(|e| e.to_string())?;
    identity.ok_or_else(|| "The database did not identify its current session.".into())
}

#[cfg(all(test, feature = "fixtures"))]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires a restricted DataStratum PostgreSQL fixture reader"]
    async fn shell_only_pages_the_bound_readers_schema() {
        let temp = tempfile::tempdir().unwrap();
        let host = Workbench::new(Some((ConnectionMode::LoopbackFixture, temp.path().into())));
        let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
            panic!("fixture session must be connected");
        };
        assert_eq!(target.database, "datastratum_fixture");
        assert_eq!(target.schema, "public");
        assert_eq!(target.transaction, "Idle");
        assert!(
            host.objects("a different session", &target.schema, None, 2, false)
                .await
                .is_err()
        );
        assert!(
            host.objects(&target.session_id, "pg_catalog", None, 2, false)
                .await
                .is_err()
        );
        assert!(
            host.objects(&target.session_id, &target.schema, None, 501, false)
                .await
                .is_err()
        );
        let first = host
            .objects(&target.session_id, &target.schema, None, 2, true)
            .await
            .unwrap();
        let next = host
            .objects(
                &target.session_id,
                &target.schema,
                first.next_after.as_deref(),
                2,
                true,
            )
            .await
            .unwrap();
        assert_eq!(first.context.session_id, target.session_id);
        assert_eq!(first.context.connection_id, target.connection_id);
        assert!(first.objects[1].name < next.objects[0].name);
        assert!(
            host.confirms_rendered_object(&target.session_id, &first.objects[0].name)
                .await
        );
        host.close().await;
        assert_eq!(
            host.context(false).await.unwrap(),
            WorkbenchContext::Disconnected
        );
        assert!(
            host.objects(&target.session_id, &target.schema, None, 2, false)
                .await
                .is_err()
        );
    }
}
