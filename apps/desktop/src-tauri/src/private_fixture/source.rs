use super::*;
use crate::profile_network::LiveDatabase;
use datastratum_core::ProfileEngine;
use datastratum_postgres::{administration::Identity, private_fixture as pg};

#[derive(Clone)]
pub(super) struct Origin {
    pub target: WorkbenchTarget,
    pub native: Identity,
    auth: String,
}
impl Origin {
    pub async fn capture(w: &Workbench, p: &Profiles, session: &str) -> Result<Self> {
        let (target, native) = w.saved_postgres_origin(parse(session)?).await?;
        let owner = parse(&target.connection_id)?;
        let (rev, fields, _, auth) = p.run(move |r| r.migration_profile(owner)).await?;
        if target.connection_revision != rev
            || fields.engine() != ProfileEngine::Postgresql
            || target.database != native.database
            || fields.username != native.login
        {
            return Err(STALE.into());
        }
        Ok(Self {
            target,
            native,
            auth,
        })
    }
    pub fn same(&self, other: &Self) -> bool {
        self.target.session_id == other.target.session_id
            && self.native == other.native
            && self.target.connection_id == other.target.connection_id
            && self.target.connection_revision == other.target.connection_revision
            && self.auth == other.auth
    }
    pub async fn live(&self, w: &Workbench) -> Result<LiveDatabase> {
        let profiles = w.saved_postgres_profiles(&self.target).await.ok_or(STALE)?;
        let owner = (
            parse(&self.target.connection_id)?,
            self.target.connection_revision,
        );
        let database = self.target.database.clone();
        let m = profiles
            .run(move |r| r.saved_material_for_database(owner, &database))
            .await?;
        #[cfg(test)]
        let ca = profiles.fixture_ca();
        #[cfg(not(test))]
        let ca = None;
        m.connect(ca).await.map_err(|e| match e.sqlstate {
            Some(code) => {
                format!("PostgreSQL refused the dedicated fixture connection [SQLSTATE {code}].")
            }
            None => "The dedicated PostgreSQL fixture connection could not be opened.".into(),
        })
    }
    pub fn scope(&self) -> Result<String> {
        // Session generation and postmaster start are checked on live work. The same
        // saved profile, database and principal can recover its local file after restart.
        serde_json::to_string(&(
            1,
            &self.target.connection_id,
            self.target.connection_revision,
            &self.auth,
            &self.native.database,
            self.native.database_oid,
            &self.native.role,
            self.native.role_oid,
            &self.native.login,
            self.native.login_oid,
        ))
        .map_err(|_| STALE.into())
    }
    pub fn matches_read(&self, source: &pg::Source) -> bool {
        let n = &self.native;
        n.database_oid == source.database_oid
            && n.database == source.database
            && n.login_oid == source.login_oid
            && n.login == source.login
            && n.role_oid == source.role_oid
            && n.role == source.role
            && n.server_start == source.server_start
    }
    pub async fn check(&self, w: &Workbench, p: &Profiles) -> Result<()> {
        if self.same(&Self::capture(w, p, &self.target.session_id).await?) {
            Ok(())
        } else {
            Err(STALE.into())
        }
    }
}
pub(super) fn error(e: pg::Error) -> String {
    match e.sqlstate.as_deref() {
        Some(code) => format!("{e} [PostgreSQL SQLSTATE {code}]"),
        None => e.to_string(),
    }
}
