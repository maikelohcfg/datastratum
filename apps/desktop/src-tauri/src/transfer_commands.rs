//! Native save-profile admission and single-use approval for customer transfer.
pub(crate) mod comparison;
mod scan;
mod store;
#[cfg(test)]
mod tests;
mod worker;
use crate::{
    profile_network::LiveDatabase,
    profiles::Profiles,
    workbench::{TableExportSource, Workbench},
};
use datastratum_core::{
    ProfileEngine, ProfileEnvironment, ProfileFields, TRANSFER_MAX_CHUNK_BYTES,
    TRANSFER_MAX_CHUNK_ROWS, TransferCustomer, TransferDifference, TransferEndpoint, TransferEntry,
    TransferMapping, TransferPhase as Phase, TransferProof, TransferRangeProof,
    TransferReceiptSummary, TransferStatus, TransferTables,
};
use datastratum_mysql::{CatalogObject, MysqlConnection, TableError, transfer as my};
use datastratum_postgres::transfer as pg;
use scan::{Chunk, Plan};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::State;
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const STALE: &str =
    "The approved transfer scope changed. Inspect the saved receipt or prepare a fresh transfer.";
const TTL: Duration = Duration::from_secs(300);
fn uuid(s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|_| "Invalid transfer identifier.".into())
}
fn db_error(e: TableError) -> String {
    match e.code {
        Some(code) => format!(
            "{} MySQL {} / {}.",
            e,
            code,
            e.sqlstate.as_deref().unwrap_or("unknown SQLSTATE")
        ),
        None => e.to_string(),
    }
}
fn pg_error(e: pg::TransferError) -> String {
    match e.sqlstate {
        Some(code) => format!("{} [PostgreSQL SQLSTATE {code}]", e.message),
        None => e.message,
    }
}
fn pg_code(message: &str) -> Option<String> {
    let (_, suffix) = message.rsplit_once("[PostgreSQL SQLSTATE ")?;
    let code = suffix.strip_suffix(']')?;
    (code.len() == 5
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
    .then(|| code.into())
}
const NOT_ADMITTED: &str = "No transfer was admitted for this review in the local journal.";
const EXPIRED: &str = "This unsubmitted transfer review expired. Prepare a fresh mapping.";
#[derive(Default)]
struct DraftPool {
    live: HashMap<Uuid, Draft>,
    expired: VecDeque<TransferStatus>,
}
impl DraftPool {
    fn expire(&mut self, id: Uuid, when: Instant) {
        if self.live.get(&id).is_some_and(|d| d.when == when)
            && let Some(d) = self.live.remove(&id)
            && d.status.phase == Phase::Ready
        {
            let mut s = d.status;
            s.phase = Phase::Blocked;
            s.approval_id = None;
            s.message = EXPIRED.into();
            if self.expired.len() >= 32 {
                self.expired.pop_front();
            }
            self.expired.push_back(s);
        }
    }
}
struct Pinned {
    live: LiveDatabase,
    native: pg::Source,
}
struct Draft {
    status: TransferStatus,
    plan: Plan,
    source: Pinned,
    when: Instant,
}
#[derive(Clone)]
pub(crate) struct Transfers {
    storage: std::result::Result<Arc<store::Store>, String>,
    drafts: Arc<Mutex<DraftPool>>,
    preparing: Arc<tokio::sync::Semaphore>,
    /// Running transfers, with the window that started each. Quitting asks about them.
    pub(crate) running: crate::running_work::Registry,
    #[cfg(test)]
    hooks: Arc<tests::Hooks>,
}
impl Transfers {
    pub fn open(dir: &Path) -> Self {
        Self {
            storage: store::Store::open(dir).map(Arc::new),
            drafts: Default::default(),
            preparing: Arc::new(tokio::sync::Semaphore::new(2)),
            running: Default::default(),
            #[cfg(test)]
            hooks: Default::default(),
        }
    }
    fn ledger(&self) -> Result<&store::Store> {
        self.storage.as_deref().map_err(Clone::clone)
    }
    fn drafts(&self) -> Result<std::sync::MutexGuard<'_, DraftPool>> {
        let mut pool = self
            .drafts
            .lock()
            .map_err(|_| "The transfer service stopped.")?;
        let expired: Vec<_> = pool
            .live
            .iter()
            .filter(|(_, d)| d.when.elapsed() >= TTL)
            .map(|(id, d)| (*id, d.when))
            .collect();
        for (id, when) in expired {
            pool.expire(id, when);
        }
        Ok(pool)
    }
    fn put(&self, d: Draft) -> Result<()> {
        let mut pool = self.drafts()?;
        let id = uuid(&d.status.id)?;
        if pool.live.len() >= 8 && !pool.live.contains_key(&id) {
            return Err("Close a prepared transfer before opening another.".into());
        }
        let when = d.when;
        pool.live.insert(id, d);
        let drafts = Arc::downgrade(&self.drafts);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(TTL.saturating_sub(when.elapsed())).await;
            if let Some(drafts) = drafts.upgrade()
                && let Ok(mut pool) = drafts.lock()
            {
                pool.expire(id, when)
            }
        });
        Ok(())
    }
    fn status(&self, id: Uuid) -> Result<TransferStatus> {
        let drafts = self.drafts()?;
        let local = drafts.live.get(&id);
        if let Some(d) = local
            && d.status.phase == Phase::Ready
        {
            return Ok(d.status.clone());
        }
        let mut s = match self.ledger()?.read(id) {
            Ok(r) => r.status,
            Err(e) if e == NOT_ADMITTED => {
                return drafts
                    .expired
                    .iter()
                    .find(|s| s.id == id.to_string())
                    .cloned()
                    .ok_or(e);
            }
            Err(e) => return Err(e),
        };
        if matches!(s.phase, Phase::Resumable | Phase::Retryable)
            && local.is_none_or(|d| d.status.approval_id != s.approval_id)
        {
            // This desktop no longer holds the source snapshot bound to the approval.
            // Leave another instance's live token intact in the immutable journal.
            s.phase = Phase::Paused;
            s.approval_id = None;
            s.message =
                "Check the saved ranges again to reopen the approved source snapshot.".into();
        }
        Ok(s)
    }
}
fn endpoint(
    id: Uuid,
    revision: u32,
    f: &ProfileFields,
    schema: &str,
    table: &str,
) -> TransferEndpoint {
    TransferEndpoint {
        profile_id: id.to_string(),
        revision,
        name: f.name.clone(),
        host: f.host.clone(),
        port: f.port,
        role: f.username.clone(),
        database: f.initial_database().into(),
        schema: schema.into(),
        table: table.into(),
        version: None,
    }
}
async fn profile(
    profiles: &Profiles,
    id: Uuid,
    revision: u32,
    engine: ProfileEngine,
    write: bool,
) -> Result<(ProfileFields, String)> {
    let (actual, fields, _, auth) = profiles.run(move |r| r.migration_profile(id)).await?;
    if actual != revision || fields.engine() != engine {
        return Err(STALE.into());
    }
    if write && fields.environment == ProfileEnvironment::Production {
        return Err(
            "This protected production profile has no explicit transfer write authorization."
                .into(),
        );
    }
    Ok((fields, auth))
}
async fn source_entry(
    w: &Workbench,
    profiles: &Profiles,
    session: &str,
    tab: &str,
) -> Result<(TableExportSource, TransferEndpoint, String)> {
    let source = w.capture_table_export(uuid(session)?, uuid(tab)?).await?;
    source.check_revision().await?;
    let (f, auth) = profile(
        profiles,
        source.connection,
        source.revision,
        ProfileEngine::Postgresql,
        false,
    )
    .await
    .map_err(|_| "Open the PostgreSQL table from its saved connection profile.")?;
    let mut e = endpoint(
        source.connection,
        source.revision,
        &f,
        &source.table.schema,
        &source.table.name,
    );
    if !f.allows_database(source.table.database_name()) {
        return Err(STALE.into());
    }
    e.database = source.table.database_name().into();
    e.role = source.table.role.clone();
    Ok((source, e, auth))
}
async fn open_pg(
    profiles: &Profiles,
    e: &TransferEndpoint,
    auth: &str,
    oid: u32,
) -> Result<Pinned> {
    let owner = (uuid(&e.profile_id)?, e.revision);
    let database = e.database.clone();
    let m = profiles
        .run(move |r| r.saved_material_for_database(owner, &database))
        .await?;
    #[cfg(test)]
    let ca = profiles.fixture_ca();
    #[cfg(not(test))]
    let ca = None;
    let mut live = m.connect(ca).await.map_err(|e| e.message)?;
    let native = pg::begin(&mut live.session, &e.schema, &e.table, oid)
        .await
        .map_err(pg_error)?;
    if native.database != e.database || native.role != e.role {
        return Err(STALE.into());
    }
    profiles.check_migration_profile(owner, auth)?;
    Ok(Pinned { live, native })
}
async fn mysql(profiles: &Profiles, e: &TransferEndpoint, auth: &str) -> Result<MysqlConnection> {
    let owner = (uuid(&e.profile_id)?, e.revision);
    let database = e.database.clone();
    let m = profiles
        .run(move |r| r.saved_material_for_database(owner, &database))
        .await?;
    let c = m.connect_mysql_editor().await.map_err(|e| e.message)?;
    profiles.check_migration_profile(owner, auth)?;
    Ok(c)
}
fn validate(profiles: &Profiles, s: &TransferStatus, plan: &Plan) -> Result<()> {
    for (e, a) in [
        (&s.source, &plan.source_auth),
        (&s.destination, &plan.destination_auth),
    ] {
        profiles.check_migration_profile((uuid(&e.profile_id)?, e.revision), a)?;
    }
    Ok(())
}
const COLUMNS: [(&str, &str, &str); 7] = [
    ("id", "BIGINT", "Preserve signed primary keys"),
    ("name", "TEXT", "Check UTF-8 byte length"),
    (
        "email",
        "VARCHAR(254)",
        "Check character length and destination uniqueness",
    ),
    (
        "credit_limit",
        "DECIMAL(24,8)",
        "Preserve all eight decimal places",
    ),
    (
        "joined_at",
        "DATETIME(6)",
        "Store UTC calendar values at microsecond precision",
    ),
    (
        "notes",
        "TEXT",
        "Preserve NULL, empty and populated strings",
    ),
    (
        "phone",
        "VARCHAR(32)",
        "Preserve NULL and check character length",
    ),
];
fn initial(source: TransferEndpoint, destination: TransferEndpoint, utc: bool) -> TransferStatus {
    TransferStatus {
        id: Uuid::new_v4().to_string(),
        source,
        destination,
        phase: Phase::Mapping,
        approval_id: None,
        manifest: None,
        key_hash: None,
        rows: 0,
        chunks: 0,
        acknowledged_rows: 0,
        observed_rows: 0,
        unknown_attempts: 0,
        recovery: None,
        completed_chunks: 0,
        existing_rows: 0,
        chunk_rows: TRANSFER_MAX_CHUNK_ROWS as u32,
        chunk_bytes: TRANSFER_MAX_CHUNK_BYTES as u32,
        first_key: None,
        last_key: None,
        message: String::new(),
        native_code: None,
        sqlstate: None,
        proof: None,
        conflict: None,
        store_utc: utc,
        mappings: Vec::new(),
    }
}
fn blocked(mut s: TransferStatus, message: String) -> TransferStatus {
    s.phase = Phase::Blocked;
    if let Some(code) = pg_code(&message) {
        s.sqlstate = Some(code)
    }
    s.message = message;
    s
}
async fn mysql_targets(profiles: &Profiles) -> Result<Vec<TransferEndpoint>> {
    profiles
        .run(|r| {
            let mut result = Vec::new();
            let mut after = None;
            loop {
                let page = r.summary(after)?;
                let more = page.len() == 100;
                for p in page {
                    let id = uuid(&p.id)?;
                    after = Some(id);
                    if p.fields.engine() == ProfileEngine::Mysql {
                        result.push(endpoint(id, p.revision, &p.fields, &p.fields.database, ""));
                        if result.len() > 256 {
                            return Err(
                                "The target picker supports up to 256 saved MySQL profiles.".into(),
                            );
                        }
                    }
                }
                if !more {
                    break;
                }
            }
            Ok(result)
        })
        .await
}
#[tauri::command]
pub(crate) async fn transfer_open(
    app: State<'_, Transfers>,
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    tab_id: String,
) -> Result<TransferEntry> {
    let (_, source, _) = source_entry(&w, &profiles, &session_id, &tab_id).await?;
    let dest = mysql_targets(&profiles).await?;
    let receipts = app.ledger()?.receipts(&source)?;
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Transfer,
        datastratum_core::UsageEngine::Postgresql,
    );
    Ok(TransferEntry {
        source,
        destinations: dest,
        receipts,
    })
}
#[tauri::command]
pub(crate) async fn transfer_tables(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    tab_id: String,
    destination_id: String,
    destination_revision: u32,
    after: Option<String>,
) -> Result<TransferTables> {
    source_entry(&w, &profiles, &session_id, &tab_id).await?;
    let id = uuid(&destination_id)?;
    let (f, auth) = profile(
        &profiles,
        id,
        destination_revision,
        ProfileEngine::Mysql,
        false,
    )
    .await?;
    let e = endpoint(id, destination_revision, &f, &f.database, "");
    let mut c = mysql(&profiles, &e, &auth).await?;
    let page = c
        .list_objects(after.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    profiles.check_migration_profile((id, destination_revision), &auth)?;
    Ok(TransferTables {
        tables: page
            .objects
            .into_iter()
            .filter(|t| t.object_type == "BASE TABLE" && t.engine.as_deref() == Some("InnoDB"))
            .map(|t| t.name)
            .collect(),
        next_after: page.next,
    })
}
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn transfer_prepare(
    app: State<'_, Transfers>,
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    tab_id: String,
    destination_id: String,
    destination_revision: u32,
    table: String,
    store_utc: bool,
) -> Result<TransferStatus> {
    let _permit = app
        .preparing
        .try_acquire()
        .map_err(|_| "Another transfer preparation is running.")?;
    if table.is_empty() || table.chars().count() > 64 || table.contains('\0') {
        return Err("Choose an existing MySQL table.".into());
    }
    let (grant, source, source_auth) = source_entry(&w, &profiles, &session_id, &tab_id).await?;
    let id = uuid(&destination_id)?;
    let (f, destination_auth) = profile(
        &profiles,
        id,
        destination_revision,
        ProfileEngine::Mysql,
        false,
    )
    .await?;
    let dest = endpoint(id, destination_revision, &f, &f.database, &table);
    let mut s = initial(source, dest, store_utc);
    let mut db = match mysql(&profiles, &s.destination, &destination_auth).await {
        Ok(db) => db,
        Err(message) => return Ok(blocked(s, message)),
    };
    s.destination.version = Some(db.report().version.clone());
    let obj = CatalogObject {
        name: table.clone(),
        object_type: "BASE TABLE".into(),
        engine: Some("InnoDB".into()),
    };
    let cols = db
        .list_columns(&obj, None)
        .await
        .map_err(|e| e.to_string())?
        .columns;
    for (name, required, rule) in COLUMNS {
        let src = grant
            .table
            .visible_columns()
            .find(|c| c.name == name)
            .map(|c| c.native_type.clone());
        let dst = cols
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.native_type.clone());
        let problem = if src.is_none() || dst.is_none() {
            Some("The mapped column is missing or inaccessible.".into())
        } else if dst
            .as_ref()
            .is_some_and(|v| !v.eq_ignore_ascii_case(required))
        {
            Some(format!("Requires {required} for this mapping."))
        } else {
            None
        };
        s.mappings.push(TransferMapping {
            column: name.into(),
            source_type: src.unwrap_or_default(),
            destination_type: dst.unwrap_or_default(),
            rule: rule.into(),
            problem,
            sample: None,
        })
    }
    if f.environment == ProfileEnvironment::Production {
        return Ok(blocked(
            s,
            "This protected production profile has no explicit transfer write authorization."
                .into(),
        ));
    }
    let target = match my::inspect(&mut db, &table, true).await {
        Ok(t) => t,
        Err(e) => {
            s.native_code = e.code;
            s.sqlstate = e.sqlstate.clone();
            return Ok(blocked(s, db_error(e)));
        }
    };
    s.destination.role = target.role.clone();
    let oid = grant.table.oid;
    let source_profiles = grant.saved_profiles().ok_or(STALE)?;
    let mut pinned = match open_pg(source_profiles, &s.source, &source_auth, oid).await {
        Ok(p) => p,
        Err(e) => return Ok(blocked(s, e)),
    };
    let scan = match scan::scan(&mut pinned, &mut db, &target).await {
        Ok(v) => v,
        Err(e) => return Ok(blocked(s, e)),
    };
    let _ = db.close().await;
    source_entry(&w, &profiles, &session_id, &tab_id).await?;
    let plan = Plan {
        oid,
        source_auth,
        destination_auth,
        pg_identity: pinned.native.identity.clone(),
        mysql_identity: target.identity,
        server: target.server_uuid,
        chunks: scan.chunks,
        extra_hash: scan.extra_hash,
        extras: scan.proof.destination_only,
    };
    validate(&profiles, &s, &plan)?;
    s.rows = scan.rows;
    s.chunks = plan.chunks.len() as u32;
    s.existing_rows = scan.existing;
    s.manifest = Some(scan.values);
    s.key_hash = Some(scan.keys);
    for c in &mut s.mappings {
        c.problem = None;
        c.sample = scan.sample.as_ref().map(|r| scan::field(r, &c.column))
    }
    if let (Some(first), Some(last)) = (plan.chunks.first(), plan.chunks.last()) {
        s.first_key = Some(first.first.to_string());
        s.last_key = Some(last.last.to_string())
    }
    if !store_utc {
        s.message =
            "Choose whether to store UTC calendar values before reviewing this transfer.".into();
        return Ok(s);
    }
    s.phase = Phase::Ready;
    s.approval_id = Some(Uuid::new_v4().to_string());
    s.message =
        "Both connections and all seven mappings were checked. Review the target before starting."
            .into();
    app.put(Draft {
        status: s.clone(),
        plan,
        source: pinned,
        when: Instant::now(),
    })?;
    Ok(s)
}
#[tauri::command]
pub(crate) async fn transfer_status(
    app: State<'_, Transfers>,
    id: String,
) -> Result<Option<TransferStatus>> {
    match app.status(uuid(&id)?) {
        Ok(s) => Ok(Some(s)),
        Err(message) if message == NOT_ADMITTED => Ok(None),
        Err(message) => Err(message),
    }
}
#[tauri::command]
pub(crate) async fn transfer_close(app: State<'_, Transfers>, id: String) -> Result<()> {
    app.drafts()?.live.remove(&uuid(&id)?);
    Ok(())
}
#[tauri::command]
pub(crate) async fn transfer_start(
    w: crate::workspaces::Scoped<Workbench>,
    app: State<'_, Transfers>,
    profiles: State<'_, Profiles>,
    id: String,
    approval_id: String,
) -> Result<TransferStatus> {
    worker::start(
        &w.jobs,
        app.inner(),
        profiles.inner(),
        uuid(&id)?,
        &approval_id,
        false,
        w.workspace().owner(),
    )
}
#[tauri::command]
pub(crate) async fn transfer_resume(
    w: crate::workspaces::Scoped<Workbench>,
    app: State<'_, Transfers>,
    profiles: State<'_, Profiles>,
    id: String,
    approval_id: String,
) -> Result<TransferStatus> {
    worker::start(
        &w.jobs,
        app.inner(),
        profiles.inner(),
        uuid(&id)?,
        &approval_id,
        true,
        w.workspace().owner(),
    )
}
#[tauri::command]
pub(crate) async fn transfer_stop(app: State<'_, Transfers>, id: String) -> Result<TransferStatus> {
    app.ledger()?.edit(uuid(&id)?, |_, r| {
        if r.status.phase == Phase::Running {
            r.status.phase = Phase::Stopping;
            r.status.message = "Stopping after the current chunk reaches an outcome.".into()
        }
        Ok(())
    })
}
#[tauri::command]
pub(crate) async fn transfer_verify(
    app: State<'_, Transfers>,
    profiles: State<'_, Profiles>,
    id: String,
) -> Result<TransferStatus> {
    worker::verify(app.inner(), profiles.inner(), uuid(&id)?).await
}
