use super::{CatalogBinding, Profiles, STALE, Source, WorkbenchTarget, Workspaces};
use crate::workbench::{EditorSource, State};
use datastratum_mysql::Family;
use uuid::Uuid;

impl Source {
    fn profiles(&self) -> Option<&Profiles> {
        match self {
            Self::Postgres(_, profiles)
            | Self::Mysql(_, profiles, _, _)
            | Self::Mongo(_, profiles, _)
            | Self::Key(_, profiles, _) => Some(profiles),
            Self::SqlServer(source) => Some(&source.profiles),
            Self::Sqlite(_) => None,
        }
    }
}

pub(super) async fn capture(
    workspaces: &Workspaces,
    owner: &str,
    workspace_id: Uuid,
    session: &str,
    server: bool,
) -> Result<CatalogBinding, String> {
    let workspace = workspaces.get_for(owner, workspace_id).ok_or(STALE)?;
    if workspace.is_closing() || !workspace.owns_session(session) {
        return Err(STALE.into());
    }
    let network = {
        let state = workspace.workbench.state.lock().await;
        match &*state {
            State::Connected(current) if current.target.session_id == session => {
                let EditorSource::Saved(profiles, ..) = &current.editors.source else {
                    return Err(STALE.into());
                };
                Some((
                    current.target.clone(),
                    "postgresql",
                    datastratum_postgres::ai_context::ROLE.to_owned(),
                    Source::Postgres(current.target.clone(), profiles.clone()),
                ))
            }
            State::Mysql(current) if current.target.session_id == session => {
                let report = current.client.report().clone();
                let engine = match report.family {
                    Some(Family::Mysql) => "mysql",
                    Some(Family::Mariadb) => "mariadb",
                    None => return Err(STALE.into()),
                };
                let native = current.client.ai_catalog_authority().ok_or(STALE)?.clone();
                let role = native.active_roles().map_or_else(
                    || native.account().to_owned(),
                    |roles| format!("{} ({roles})", native.account()),
                );
                Some((
                    current.target.clone(),
                    engine,
                    role,
                    Source::Mysql(
                        current.target.clone(),
                        current.profiles.clone(),
                        report,
                        native,
                    ),
                ))
            }
            State::SqlServer(current) if current.target.session_id == session => Some((
                current.target.clone(),
                "sqlserver",
                current.source.identity.database_user.clone(),
                Source::SqlServer(current.source.clone()),
            )),
            State::Sqlite(current) if current.receipt.session_id == session => {
                return Ok(CatalogBinding {
                    engine: "sqlite".into(),
                    workspace: workspace_id,
                    session: session.into(),
                    connection_id: session.into(),
                    revision: 0,
                    name: current.receipt.name.clone(),
                    database: "main".into(),
                    environment: "local".into(),
                    role: "read-only main file".into(),
                    owner: owner.into(),
                    authority: None,
                    origin: Default::default(),
                    source: Source::Sqlite(current.file.clone()),
                    server: None,
                    member: None,
                });
            }
            _ => None,
        }
    };
    let (target, engine, role, source) = match network {
        Some(network) => network,
        None => {
            if let Some((target, profiles, native, role)) =
                workspace.mongo.ai_catalog_binding(session).await
            {
                (
                    target.clone(),
                    "mongodb",
                    role,
                    Source::Mongo(target, profiles, native),
                )
            } else if let Some((target, profiles, keyspace)) =
                workspace.workbench.keys.ai_keyspace_binding(session).await
            {
                let identity = target
                    .engine
                    .split_ascii_whitespace()
                    .next()
                    .unwrap_or_default();
                let engine = if identity.eq_ignore_ascii_case("redis") {
                    "redis"
                } else if identity.eq_ignore_ascii_case("valkey") {
                    "valkey"
                } else {
                    return Err(STALE.into());
                };
                let role = target
                    .key_username
                    .clone()
                    .unwrap_or_else(|| "default".into());
                (
                    target.clone(),
                    engine,
                    role,
                    Source::Key(target, profiles, keyspace),
                )
            } else {
                return Err(STALE.into());
            }
        }
    };
    if target.environment_launched
        || target.database.is_empty() && !(server && matches!(source, Source::Mysql(..)))
    {
        return Err(STALE.into());
    }
    let WorkbenchTarget {
        connection_id,
        connection_revision: revision,
        connection_name: name,
        environment,
        database,
        ..
    } = target;
    let authority = {
        let id = Uuid::parse_str(&connection_id).map_err(|_| STALE)?;
        let (actual, _, _, authority) = source
            .profiles()
            .ok_or(STALE)?
            .run(move |registry| registry.migration_profile(id))
            .await?;
        if actual != revision {
            return Err(STALE.into());
        }
        Some(authority)
    };
    Ok(CatalogBinding {
        engine: engine.into(),
        workspace: workspace_id,
        session: session.into(),
        connection_id,
        revision,
        name,
        database,
        environment: environment.to_ascii_lowercase(),
        role,
        owner: owner.into(),
        authority,
        origin: Default::default(),
        source,
        server: None,
        member: None,
    })
}

pub(crate) async fn bind(
    workspaces: &Workspaces,
    owner: &str,
    workspace: Uuid,
    session: &str,
) -> Result<CatalogBinding, String> {
    let bound = capture(workspaces, owner, workspace, session, false).await?;
    bound.check(workspaces).await?;
    Ok(bound)
}

impl CatalogBinding {
    pub(crate) fn profiles(&self) -> Option<&Profiles> {
        self.source.profiles()
    }

    pub(crate) async fn observe_postgres_reader(
        &self,
        workspaces: &Workspaces,
    ) -> Result<datastratum_postgres::administration::Identity, String> {
        if let Some(member) = self.postgres_member_identity(workspaces).await? {
            return Ok(member);
        }
        let Source::Postgres(expected, _) = &self.source else {
            return Err(STALE.into());
        };
        let workspace = workspaces
            .get_for(&self.owner, self.workspace)
            .ok_or(STALE)?;
        let session = Uuid::parse_str(&self.session).map_err(|_| STALE)?;
        let (target, identity) = workspace.workbench.saved_postgres_origin(session).await?;
        if target != *expected {
            return Err(STALE.into());
        }
        Ok(identity)
    }

    pub(crate) fn matches_mysql_reader(&self, client: &datastratum_mysql::MysqlConnection) -> bool {
        let Source::Mysql(_, _, report, expected) = &self.source else {
            return false;
        };
        if self.member.is_some() {
            let observed = client.report();
            return observed.family == report.family
                && observed.version == report.version
                && observed.comment == report.comment
                && observed.database.as_deref() == Some(self.database.as_str())
                && client
                    .ai_catalog_authority()
                    .is_some_and(|native| native.same_server_reader(expected));
        }
        client.report() == report
            && client
                .ai_catalog_authority()
                .is_some_and(|observed| observed.same_reader(expected))
    }

    pub(crate) async fn confirm_mysql_reader(&self, workspaces: &Workspaces) -> Result<(), String> {
        let Source::Mysql(expected, _, report, identity) = &self.source else {
            return Err(STALE.into());
        };
        let workspace = workspaces
            .get_for(&self.owner, self.workspace)
            .ok_or(STALE)?;
        let mut state = workspace.workbench.state.lock().await;
        let State::Mysql(open) = &mut *state else {
            return Err(STALE.into());
        };
        if open.target != *expected || open.client.report() != report {
            return Err(STALE.into());
        }
        open.client
            .confirm_ai_catalog_authority(identity)
            .await
            .map_err(|_| STALE.into())
    }

    pub(crate) fn open_sqlite_read(&self) -> Result<datastratum_sqlite::Session, String> {
        let Source::Sqlite(file) = &self.source else {
            return Err(STALE.into());
        };
        file.lock()
            .map_err(|_| STALE)?
            .open_ai_catalog()
            .map_err(|error| error.to_string())
    }

    pub(crate) async fn with_authority<T>(
        &self,
        workspaces: &Workspaces,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        Self::with_authorities(workspaces, &[self], action).await
    }

    /// Acquire distinct native states in workspace order, then hold window and
    /// close authority and all saved profile fingerprints through one handoff.
    /// The synchronous callback must never re-enter the workspace registry.
    pub(crate) async fn with_authorities<T>(
        workspaces: &Workspaces,
        bindings: &[&Self],
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let kind = |binding: &Self| match binding.source {
            Source::Mongo(..) => 1,
            Source::Key(..) => 2,
            _ => 0,
        };
        let mut ordered = bindings.to_vec();
        ordered.sort_unstable_by_key(|binding| {
            (binding.workspace, kind(binding), binding.server.is_none())
        });
        if ordered.windows(2).any(|pair| {
            pair[0].workspace == pair[1].workspace
                && kind(pair[0]) == kind(pair[1])
                && (pair[0].session != pair[1].session
                    || pair[0].owner != pair[1].owner
                    || pair[0].connection_id != pair[1].connection_id
                    || pair[0].revision != pair[1].revision
                    || pair[0].authority != pair[1].authority
                    || matches!((&pair[0].server,&pair[1].server),(Some(a),Some(b)) if a != b))
        }) {
            return Err(STALE.into());
        }
        ordered.dedup_by_key(|binding| (binding.workspace, kind(binding)));
        let handles = ordered
            .iter()
            .map(|binding| {
                workspaces
                    .get_for(&binding.owner, binding.workspace)
                    .ok_or(STALE.to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut guards: Vec<Box<dyn Send + '_>> = Vec::with_capacity(handles.len());
        for (&binding, workspace) in ordered.iter().zip(&handles) {
            match &binding.source {
                Source::Mongo(target, _, native) => {
                    guards.push(Box::new(
                        workspace.mongo.lock_ai_catalog(target, *native).await?,
                    ));
                }
                Source::Key(target, _, _) => {
                    guards.push(Box::new(
                        workspace.workbench.keys.lock_ai_keyspace(target).await?,
                    ));
                }
                source => {
                    let state = workspace.workbench.state.lock().await;
                    let current = match (source, &*state) {
                        (Source::Postgres(target, _), State::Connected(open)) => {
                            crate::workbench::Workbench::saved_binding(&state, target)
                                && binding
                                    .postgres_generation_matches(open.metadata.native_generation())
                        }
                        (Source::Mysql(target, _, report, native), State::Mysql(open)) => {
                            &open.target == target
                                && open.client.report() == report
                                && open.client.ai_catalog_authority() == Some(native)
                        }
                        (Source::SqlServer(saved), State::SqlServer(open)) => {
                            open.source.catalog == saved.catalog
                        }
                        (Source::Sqlite(file), State::Sqlite(open)) => {
                            open.receipt.session_id == binding.session
                                && std::sync::Arc::ptr_eq(file, &open.file)
                        }
                        _ => false,
                    };
                    if !current {
                        return Err(STALE.into());
                    }
                    guards.push(Box::new(state));
                }
            }
        }
        let selected: Vec<_> = ordered
            .iter()
            .map(|binding| (binding.workspace, binding.owner.as_str()))
            .collect();
        let profiles = ordered.iter().find_map(|binding| binding.profiles());
        let mut authority = Vec::new();
        if let Some(profiles) = profiles {
            for binding in &ordered {
                if let Some(store) = binding.profiles() {
                    if store.directory() != profiles.directory() {
                        return Err(STALE.into());
                    }
                    let id = Uuid::parse_str(&binding.connection_id).map_err(|_| STALE)?;
                    authority.push((
                        (id, binding.revision),
                        binding.authority.as_deref().ok_or(STALE)?,
                    ));
                }
            }
        }
        let result = workspaces.with_open_workspaces(&selected, || {
            if let Some(profiles) = profiles {
                profiles.with_profile_authorities(&authority, action)?
            } else {
                action()
            }
        });
        drop(guards);
        result
    }

    pub(crate) async fn check(&self, workspaces: &Workspaces) -> Result<(), String> {
        let workspace = workspaces
            .get_for(&self.owner, self.workspace)
            .ok_or(STALE)?;
        if workspace.is_closing() || !workspace.owns_session(&self.session) {
            return Err(STALE.into());
        }
        if let Some(profiles) = self.source.profiles() {
            let id = Uuid::parse_str(&self.connection_id).map_err(|_| STALE)?;
            if !workspace.holds_saved_revision((id, self.revision)) {
                return Err(STALE.into());
            }
            profiles.check_migration_profile(
                (id, self.revision),
                self.authority.as_deref().ok_or(STALE)?,
            )?;
        }
        let agrees = match &self.source {
            Source::Postgres(target, _) => {
                let state = workspace.workbench.state.lock().await;
                matches!(&*state, State::Connected(open)
                    if crate::workbench::Workbench::saved_binding(&state, target)
                    && self.postgres_generation_matches(open.metadata.native_generation()))
            }
            Source::Mysql(target, _, report, native) => {
                let state = workspace.workbench.state.lock().await;
                matches!(&*state, State::Mysql(open) if &open.target == target && open.client.report() == report && open.client.ai_catalog_authority() == Some(native))
            }
            Source::SqlServer(saved) => {
                saved.check()?;
                let state = workspace.workbench.state.lock().await;
                matches!(&*state, State::SqlServer(open) if open.source.catalog == saved.catalog)
            }
            Source::Sqlite(file) => {
                let state = workspace.workbench.state.lock().await;
                matches!(&*state, State::Sqlite(open) if open.receipt.session_id == self.session && std::sync::Arc::ptr_eq(file, &open.file))
            }
            Source::Mongo(target, _, native) => workspace
                .mongo
                .ai_catalog_binding(&self.session)
                .await
                .is_some_and(|(current, _, observed, _)| current == *target && observed == *native),
            Source::Key(target, _, _) => workspace
                .workbench
                .keys
                .ai_keyspace_binding(&self.session)
                .await
                .is_some_and(|(current, _, _)| current == *target),
        };
        if !agrees || workspace.is_closing() || !workspace.owns_session(&self.session) {
            return Err(STALE.into());
        }
        Ok(())
    }
}

impl CatalogBinding {
    pub(crate) fn require_established_login(&mut self) {
        match &mut self.source {
            Source::Postgres(_, profiles)
            | Source::Mysql(_, profiles, ..)
            | Source::Key(_, profiles, _)
            | Source::Mongo(_, profiles, _) => profiles.require_established_login(),
            Source::SqlServer(saved) => saved.profiles.require_established_login(),
            Source::Sqlite(_) => {}
        }
    }

    /// A single-database grant skips server inventory. Capture the native
    /// identity only for an explicit remembered grant, including promotion
    /// from a timed one. Newly opened sessions must reproduce that observation.
    pub(crate) async fn observe_origin(&self, workspaces: &Workspaces) -> Result<(), String> {
        use sha2::{Digest, Sha256};
        if self.server.is_some() {
            return Ok(());
        }
        let workspace = workspaces
            .get_for(&self.owner, self.workspace)
            .ok_or(STALE)?;
        self.check(workspaces).await?;
        let bytes = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            let value = match &self.source {
                Source::Postgres(..) => {
                    serde_json::to_vec(&self.observe_postgres_reader(workspaces).await?)
                }
                Source::SqlServer(saved) => {
                    let (origin, db) = workspace
                        .workbench
                        .ai_sqlserver_scope(saved, Some(Some(&self.database)))
                        .await?;
                    if db.len() != 1 || db[0].name != self.database {
                        return Err(STALE.to_owned());
                    }
                    serde_json::to_vec(&(origin, db))
                }
                Source::Mongo(_, _, native) => {
                    let (origin, db) = workspace
                        .mongo
                        .ai_server_scope(&self.session, *native, Some(Some(&self.database)))
                        .await?;
                    if db.len() != 1 || db[0] != self.database {
                        return Err(STALE.to_owned());
                    }
                    serde_json::to_vec(&(origin, db))
                }
                Source::Key(_, _, reader) => {
                    reader.confirm().await.map_err(|_| STALE)?;
                    serde_json::to_vec(&(reader.run_id().ok_or(STALE)?, reader.database()))
                }
                Source::Mysql(_, _, _, native) => {
                    self.confirm_mysql_reader(workspaces).await?;
                    serde_json::to_vec(&(
                        native.server_marker(),
                        native.account(),
                        native.active_roles(),
                    ))
                }
                Source::Sqlite(_) => return Err(STALE.to_owned()),
            };
            value.map_err(|_| STALE.to_owned())
        })
        .await
        .map_err(|_| "Checking the saved database identity timed out. Try again.")??;
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        if *self.origin.get_or_init(|| digest) != digest {
            return Err(STALE.into());
        }
        Ok(())
    }

    /// Reconnection uses the reviewed saved profile and observed reader. Do
    /// not retain a workspace ID, DB thread, editor connection or a credential.
    pub(crate) fn remembered_origin(&self) -> Result<(&str, [u8; 32]), String> {
        use super::databases::ServerOrigin;
        use sha2::{Digest, Sha256};
        let authority = self.authority.as_ref().ok_or(STALE)?;
        let native = match &self.source {
            Source::Mysql(_, _, _, current) => current.server_marker(),
            Source::SqlServer(saved) => &saved.identity.login,
            Source::Sqlite(_) => return Err(STALE.into()),
            Source::Key(_, _, reader) => reader.run_id().ok_or(STALE)?,
            _ => "",
        };
        let server = match self.server.as_deref() {
            Some(ServerOrigin::Postgres(_, identity)) => serde_json::to_vec(identity),
            Some(ServerOrigin::SqlServer(identity)) => serde_json::to_vec(identity),
            Some(ServerOrigin::Mongo(identity)) => serde_json::to_vec(identity),
            Some(_) => Ok(Vec::new()),
            None => Ok(self.origin.get().ok_or(STALE)?.to_vec()),
        }
        .map_err(|_| STALE)?;
        let canonical =
            serde_json::to_vec(&(authority, native, server, &self.member)).map_err(|_| STALE)?;
        Ok((&self.owner, Sha256::digest(canonical).into()))
    }
}
