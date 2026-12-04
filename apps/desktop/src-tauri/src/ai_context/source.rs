use crate::{profile_network::LiveDatabase, profiles::Profiles, workbench::Workbench};
use datastratum_core::{ProfileEngine, WorkbenchTarget};
use datastratum_postgres::{administration::Identity, ai_context as catalog};
use uuid::Uuid;

use super::{Result, STALE, uuid};

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Source {
    pub target: WorkbenchTarget,
    pub owner: Uuid,
    pub native: Identity,
    pub(crate) authority: String,
}

impl Source {
    pub async fn capture(w: &Workbench, p: &Profiles, session: &str) -> Result<Self> {
        let (target, native) = w.saved_postgres_origin(uuid(session)?).await?;
        let owner = uuid(&target.connection_id)?;
        let (revision, fields, _, authority) = p.run(move |r| r.migration_profile(owner)).await?;
        if revision != target.connection_revision
            || fields.engine() != ProfileEngine::Postgresql
            || native.database != target.database
            || fields.username != native.login
        {
            return Err(STALE.into());
        }
        Ok(Self {
            target,
            owner,
            native,
            authority,
        })
    }

    pub async fn check(&self, w: &Workbench, p: &Profiles) -> Result<()> {
        if !w.has_saved_postgres_binding(&self.target).await {
            return Err(STALE.into());
        }
        self.check_profile(p)
    }

    /// Hold both saved authorities until one synchronous publication finishes.
    pub(crate) async fn with_authority<T>(
        &self,
        w: &Workbench,
        p: &Profiles,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let application = w
            .with_saved_postgres_binding(&self.target, || {
                p.with_migration_profile(
                    (self.owner, self.target.connection_revision),
                    &self.authority,
                    action,
                )
            })
            .await
            .ok_or(STALE)?;
        application?
    }

    pub fn check_profile(&self, p: &Profiles) -> Result<()> {
        p.check_migration_profile(
            (self.owner, self.target.connection_revision),
            &self.authority,
        )
        .map_err(|_| STALE.into())
    }

    pub async fn connect_live(&self, w: &Workbench) -> Result<LiveDatabase> {
        let profiles = w.saved_postgres_profiles(&self.target).await.ok_or(STALE)?;
        self.connect(&profiles).await
    }

    pub async fn connect(&self, p: &Profiles) -> Result<LiveDatabase> {
        let owner = (self.owner, self.target.connection_revision);
        let database = self.target.database.clone();
        let material = p
            .run(move |r| r.saved_material_for_database(owner, &database))
            .await?;
        #[cfg(test)]
        let ca = p.fixture_ca();
        #[cfg(not(test))]
        let ca = None;
        material
            .connect(ca)
            .await
            .map_err(|error| match error.sqlstate {
                Some(code) => format!(
                    "Could not open the dedicated PostgreSQL metadata connection [SQLSTATE {code}]."
                ),
                None => "Could not open the dedicated PostgreSQL metadata connection.".into(),
            })
    }

    pub async fn observe(
        &self,
        live: &mut LiveDatabase,
        schema: &str,
        table: &str,
        selected: Option<&[String]>,
    ) -> Result<catalog::Table> {
        catalog::observe(&mut live.session, &self.native, schema, table, selected).await
    }
}
