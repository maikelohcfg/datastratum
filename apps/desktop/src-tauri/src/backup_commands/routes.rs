use super::*;
use crate::profile_network::LiveDatabase;
use datastratum_core::{ProfileEngine, ProfileEnvironment, ProfileFields};
use datastratum_credentials::SecretValue;

pub(super) fn endpoint(id: Uuid, revision: u32, f: &ProfileFields) -> BackupEndpoint {
    BackupEndpoint {
        profile_id: id.to_string(),
        revision,
        name: f.name.clone(),
        host: f.host.clone(),
        port: f.port,
        database: f.initial_database().into(),
        role: f.username.clone(),
        version: None,
    }
}
pub(crate) async fn profile(
    profiles: &Profiles,
    id: Uuid,
    revision: Option<u32>,
) -> Result<(ProfileFields, BackupEndpoint, String, bool)> {
    let (actual, fields, _, auth) = profiles.run(move |r| r.migration_profile(id)).await?;
    if fields.engine() != ProfileEngine::Postgresql || revision.is_some_and(|v| v != actual) {
        return Err(STALE.into());
    }
    let e = endpoint(id, actual, &fields);
    let prod = fields.environment == ProfileEnvironment::Production;
    Ok((fields, e, auth, prod))
}
pub(super) async fn destinations(profiles: &Profiles) -> Result<Vec<BackupEndpoint>> {
    profiles
        .run(|r| {
            let mut dest = vec![];
            let mut after = None;
            loop {
                let page = r.summary(after)?;
                let more = page.len() == 100;
                for p in page {
                    let id = uuid(&p.id)?;
                    after = Some(id);
                    if p.fields.engine() == ProfileEngine::Postgresql {
                        dest.push(endpoint(id, p.revision, &p.fields));
                        if dest.len() > 256 {
                            return Err(
                                "The restore picker supports up to 256 saved PostgreSQL profiles."
                                    .into(),
                            );
                        }
                    }
                }
                if !more {
                    break;
                }
            }
            Ok(dest)
        })
        .await
}

pub(super) struct BoundSource {
    pub endpoint: BackupEndpoint,
    pub auth: String,
    pub origin: Result<pg::Database>,
    pub profiles: Profiles,
}
impl BoundSource {
    pub async fn get(w: &Workbench, profiles: &Profiles, id: &str) -> Result<Self> {
        let (context, origin, source_profiles) = w.backup_source(uuid(id)?).await?;
        let (fields, mut endpoint, auth, _) = profile(
            profiles,
            uuid(&context.connection_id)?,
            Some(context.connection_revision),
        )
        .await?;
        if !fields.allows_database(&context.database)
            || origin
                .as_ref()
                .is_ok_and(|db| db.name != context.database || db.role != endpoint.role)
        {
            return Err(STALE.into());
        }
        endpoint.database = context.database;
        endpoint.version = Some(context.engine);
        Ok(Self {
            endpoint,
            auth,
            origin,
            profiles: source_profiles,
        })
    }
}
pub(crate) struct Connection {
    pub live: LiveDatabase,
    pub endpoint: BackupEndpoint,
    pub auth: String,
    pub secret: Option<SecretValue>,
    pub ca: Option<Vec<u8>>,
    pub host: String,
}
impl Connection {
    pub fn check(&self, profiles: &Profiles) -> Result<()> {
        profiles.check_migration_profile(
            (uuid(&self.endpoint.profile_id)?, self.endpoint.revision),
            &self.auth,
        )
    }
}
pub(crate) async fn open_connection(
    profiles: &Profiles,
    endpoint: &BackupEndpoint,
    expected: &str,
    allow_rename: bool,
    for_dump: bool,
) -> Result<Connection> {
    let id = uuid(&endpoint.profile_id)?;
    let (fields, mut e, auth, _) =
        profile(profiles, id, (!allow_rename).then_some(endpoint.revision)).await?;
    if auth != expected || !fields.allows_database(&endpoint.database) || e.role != endpoint.role {
        return Err(STALE.into());
    }
    e.database.clone_from(&endpoint.database);
    let database = endpoint.database.clone();
    let owner = (id, e.revision);
    let m = profiles
        .run(move |r| r.saved_material_for_database(owner, &database))
        .await?;
    let secret = m
        .secret
        .as_ref()
        .filter(|_| for_dump)
        .map(|s| SecretValue::new(s.expose().to_vec()));
    let host =
        datastratum_profiles::canonical_host(&fields.host).ok_or("Invalid saved database host.")?;
    #[cfg(test)]
    let ca = profiles.fixture_ca().map(<[u8]>::to_vec);
    #[cfg(not(test))]
    let ca: Option<Vec<u8>> = None;
    let live = m.connect(ca.as_deref()).await.map_err(|e| e.message)?;
    let c = Connection {
        live,
        endpoint: e,
        auth,
        secret,
        ca,
        host,
    };
    c.check(profiles)?;
    Ok(c)
}
