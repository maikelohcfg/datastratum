//! Native ownership of checked PostgreSQL migration writers and durable run receipts.
mod journal;
mod proof;
mod worker;

use super::{
    CapturedSchema, Error, Kind, Result, Snapshots, Switch, comparison, error, stale, storage,
    store, uuid,
};
use crate::{profile_network::LiveDatabase, profiles::Profiles};
use datastratum_core::{
    MigrationApplyEvidence as Item, MigrationApplyEvidencePage as EvidencePage,
    MigrationApplyPhase as Phase, MigrationApplyStatus as Status,
    MigrationEvidenceSection as Section, MigrationOmission, MigrationSqlPage,
    MigrationStatementBound as Bound, MigrationStep, MigrationStepKind,
    MigrationTransactionOutcome as Tx, MigrationVerification as Verification, ProfileEngine,
    ProfileEnvironment, SnapshotReceipt, WorkbenchTarget,
};
use datastratum_postgres::migration::{self, Failure, MigrationError, Target, Writer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

type Pair = (String, String);
const TTL: Duration = Duration::from_secs(300);
fn pair(l: String, r: String) -> Result<Pair> {
    if uuid(&l)? == uuid(&r)? {
        return Err(error(Kind::Invalid, "Choose two distinct captures."));
    }
    Ok((l, r))
}
trait StatusPair {
    fn pair(&self) -> Pair;
}
impl StatusPair for Status {
    fn pair(&self) -> Pair {
        (self.reference_id.clone(), self.target_id.clone())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Reviewed {
    pub(super) reference: SnapshotReceipt,
    pub(super) target: SnapshotReceipt,
    pub(super) fingerprint: String,
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) native: Target,
    pub(super) route: Option<String>,
    pub(super) authority: Option<String>,
    pub(super) steps: Vec<MigrationStep>,
    pub(super) omissions: Vec<MigrationOmission>,
    /// Chosen by the operator in the approval dialog and bound to the run
    /// before it is claimed. Runs recorded by earlier builds used 15 seconds.
    #[serde(default)]
    pub(super) statement_bound: Bound,
    // Durable SQL is stored separately for bounded byte-range reads.
    #[serde(skip)]
    pub(super) sql: String,
}
impl Reviewed {
    fn owner(&self) -> Result<(Uuid, u32)> {
        Ok((
            uuid(&self.target.connection_id)?,
            self.target.connection_revision,
        ))
    }
    fn sql_hash(&self) -> String {
        format!("{:x}", Sha256::digest(self.sql.as_bytes()))
    }
    fn initial(&self) -> Status {
        Status {
            reference_id: self.reference.id.clone(),
            target_id: self.target.id.clone(),
            plan_fingerprint: self.fingerprint.clone(),
            sql_hash: self.sql_hash(),
            phase: Phase::Disconnected,
            verification: Verification::Unchecked,
            run_id: None,
            approval_id: None,
            endpoint: Some(format!("{}:{}", self.host, self.port)),
            step_count: self.steps.len() as u32,
            destructive_steps: comparison::migration::destructive_steps(&self.steps),
            completed_steps: 0,
            executed_steps: 0,
            transactions: vec![Tx::NotStarted; transaction_count(&self.steps)],
            statement_bound: self.statement_bound,
            omission_count: self.omissions.len() as u32,
            unexpected_count: 0,
            message: "Connect to the saved target to check this transaction.".into(),
            lock_summary: lock_summary(&self.steps),
            sqlstate: None,
            fresh_target: None,
        }
    }
    fn publish_target(&self) -> WorkbenchTarget {
        WorkbenchTarget {
            connection_id: self.target.connection_id.clone(),
            connection_revision: self.target.connection_revision,
            environment_launched: false,
            key_username: None,
            mysql_identity: None,
            mysql_username: None,
            session_id: Uuid::new_v4().to_string(),
            connection_name: self.target.connection_name.clone(),
            environment: String::new(),
            database: self.target.database.clone(),
            schema: self.target.schema.clone(),
            host: self.host.clone(),
            port: self.port,
            engine: "PostgreSQL".into(),
            transaction: "Idle".into(),
        }
    }
    async fn policy(&self, profiles: &Profiles, for_write: bool) -> Result<String> {
        let owner = self.owner()?;
        let (revision,mut fields,pinned,authority) = profiles.run(move|r|r.migration_profile(owner.0)).await
            .map_err(|_|error(Kind::Stale,"The saved target profile is unavailable. Capture the target with its current saved profile."))?;
        if revision != owner.1
            || self
                .authority
                .as_ref()
                .is_some_and(|bound| bound != &authority)
        {
            return Err(error(
                Kind::Stale,
                "The saved target revision, credential reference or authority changed. Review the current saved profile.",
            ));
        }
        if fields.engine() != ProfileEngine::Postgresql
            || datastratum_profiles::canonical_host(&fields.host).as_deref() != Some(&self.host)
            || fields.port != self.port
            || !fields.allows_database(&self.native.database)
            || self.target.database != self.native.database
        {
            return Err(error(
                Kind::Stale,
                "The saved profile does not match the reviewed PostgreSQL endpoint and database.",
            ));
        }
        fields.database.clone_from(&self.native.database);
        if self
            .route
            .as_ref()
            .is_some_and(|expected| expected != &route_identity(&fields, pinned.as_deref()))
        {
            return Err(error(
                Kind::Stale,
                "The saved PostgreSQL transport changed since approval.",
            ));
        }
        if for_write && fields.environment == ProfileEnvironment::Production {
            return Err(error(
                Kind::Denied,
                "This protected production profile has no explicit authorization for automated schema changes.",
            ));
        }
        Ok(authority)
    }
    // A terminal receipt can be observed at a later profile revision only while
    // every authority-relevant setting is still bound. Execution uses self.owner()
    // from the approved plan and never adopts this read-only identity.
    async fn verification_profile(&self, profiles: &Profiles) -> Result<Self> {
        let owner = self.owner()?;
        let (revision, fields, _, identity) = profiles
            .run(move |r| r.migration_profile(owner.0))
            .await
            .map_err(|_| stale())?;
        if revision < owner.1 || self.authority.as_ref() != Some(&identity) {
            return Err(error(
                Kind::Stale,
                "The original authority, credential reference or transport no longer matches the saved profile. The outcome remains unverified.",
            ));
        }
        let mut verified = self.clone();
        verified.target.connection_revision = revision;
        verified.target.connection_name = fields.name;
        Ok(verified)
    }
    async fn open(
        &self,
        profiles: &Profiles,
        write: bool,
    ) -> Result<(LiveDatabase, String, String)> {
        let authority = self.policy(profiles, write).await?;
        let owner = self.owner()?;
        let database = self.native.database.clone();
        let material = profiles
            .run(move |r| r.saved_material_for_database(owner, &database))
            .await
            .map_err(|_| {
                error(
                    Kind::Denied,
                    "Open the saved profile and supply its native credential, then reconnect.",
                )
            })?;
        let route = route_identity(&material.fields, material.pinned.as_deref());
        if self
            .route
            .as_ref()
            .is_some_and(|expected| expected != &route)
        {
            return Err(error(
                Kind::Stale,
                "The saved PostgreSQL transport changed since approval.",
            ));
        }
        #[cfg(test)]
        let ca = profiles.fixture_ca();
        #[cfg(not(test))]
        let ca = None;
        let live = material.connect(ca).await.map_err(|e| Error {
            kind: Kind::Denied,
            message: e.message,
            sqlstate: e.sqlstate,
        })?;
        if self.policy(profiles, write).await? != authority {
            return Err(stale());
        }
        Ok((live, route, authority))
    }
}

fn route_identity(fields: &datastratum_core::ProfileFields, pinned: Option<&str>) -> String {
    let bastion = fields.ssh.as_ref().map(|s| {
        (
            datastratum_profiles::canonical_host(&s.host),
            s.port,
            &s.username,
            pinned,
        )
    });
    let mut sha = Sha256::new();
    serde_json::to_writer(
        &mut sha,
        &(
            datastratum_profiles::canonical_host(&fields.host),
            fields.port,
            &fields.database,
            bastion,
        ),
    )
    .expect("scalar route metadata is serializable");
    format!("{:x}", sha.finalize())
}

fn transaction_count(steps: &[MigrationStep]) -> usize {
    steps.iter().map(|s| s.transaction).max().unwrap_or(0) as usize
}
/// Steps in the given transactions, counted from 1.
fn steps_through(steps: &[MigrationStep], transaction: u32) -> u32 {
    steps
        .iter()
        .filter(|s| s.transaction <= transaction)
        .count() as u32
}

/// Replace every entry in `from` with `to`. An acknowledged outcome is final.
fn settle(s: &mut Status, from: &[Tx], to: Tx) {
    for t in &mut s.transactions {
        if from.contains(t) {
            *t = to;
        }
    }
}

/// One sentence per transaction of a two-transaction run, or for a single
/// transaction whose outcome is unknown. Runs from earlier builds have none.
fn transaction_summary(transactions: &[Tx]) -> String {
    let mut text = Vec::new();
    match transactions {
        [only] => {
            if *only == Tx::Unknown {
                text.push("Whether the transaction committed is still unknown.");
            }
        }
        [main, validation] => {
            text.push(match main {
                Tx::Committed => "The main transaction committed and its steps are in place.",
                Tx::NotCommitted => "The main transaction did not commit.",
                Tx::Unknown => "Whether the main transaction committed is still unknown.",
                _ => "",
            });
            text.push(match (main, validation) {
                (_, Tx::Committed) => "Validation committed.",
                (Tx::Committed, Tx::NotCommitted | Tx::NotStarted) => {
                    "Validation did not commit, so its CHECK constraints remain NOT VALID."
                }
                (_, Tx::Unknown) => "Whether validation committed is still unknown.",
                _ => "",
            });
        }
        _ => (),
    }
    text.retain(|t| !t.is_empty());
    text.join(" ")
}

fn lock_summary(steps: &[MigrationStep]) -> String {
    use datastratum_core::MigrationBlocking as Blocking;
    // Each step carries the strongest lock its transaction holds on its table.
    let mut held: [BTreeMap<Blocking, BTreeSet<&str>>; 2] = Default::default();
    // Data reads that hold the first transaction's locks: index builds and validation.
    let mut reads = [false; 2];
    for step in steps {
        let tables = &mut held[usize::from(step.transaction == 2)];
        tables
            .entry(step.risk.blocking)
            .or_default()
            .insert(step.object.table.as_str());
        if step.transaction == 1 {
            use datastratum_core::MigrationDataAccess as Data;
            reads[0] |= step.risk.data == Data::Scans;
            reads[1] |= step.risk.data == Data::Validates;
        }
    }
    let table_scope = |tables: &BTreeSet<&str>| {
        if tables.len() == 1 {
            datastratum_postgres::table::quote(tables.first().unwrap())
        } else {
            format!("{} tables", tables.len())
        }
    };
    let describe = |tables: &BTreeMap<Blocking, BTreeSet<&str>>| {
        tables
            .iter()
            .rev()
            .map(|(mode, names)| match mode {
                Blocking::ReadsAndWrites => format!(
                    "ACCESS EXCLUSIVE on {} blocks reads and writes",
                    table_scope(names)
                ),
                Blocking::Writes => {
                    format!("SHARE on {} blocks concurrent writes", table_scope(names))
                }
                Blocking::SchemaChanges => format!(
                    "SHARE UPDATE EXCLUSIVE on {} blocks other schema changes while reads and writes continue",
                    table_scope(names)
                ),
            })
            .collect::<Vec<_>>()
            .join(". ")
    };
    let end = match reads {
        [true, true] => "through the index builds, validation and commit",
        [true, false] => "through the index builds and commit",
        [false, true] => "through the validation and commit",
        [false, false] => "through commit",
    };
    let mut text = format!(
        "{}. PostgreSQL holds these locks {end}. Catalog checks also hold ACCESS SHARE on captured tables and visible foreign-key targets through commit, which can delay exclusive DDL.",
        describe(&held[0])
    );
    if !held[1].is_empty() {
        text.push_str(&format!(
            " After the first transaction commits, a second transaction validates the added CHECK constraints: {} until it commits.",
            describe(&held[1])
        ));
    }
    text
}

struct Prepared {
    plan: Arc<Reviewed>,
    status: Status,
    live: Option<LiveDatabase>,
    writer: Option<Writer>,
    generation: Uuid,
}
#[derive(Clone)]
pub(super) struct Runtime {
    directory: PathBuf,
    prepared: Arc<Mutex<HashMap<Pair, Arc<Mutex<Prepared>>>>>,
    cancels: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
}
impl Runtime {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            prepared: Default::default(),
            cancels: Default::default(),
        }
    }
    async fn get(&self, key: &Pair) -> Result<Arc<Mutex<Prepared>>> {
        self.prepared.lock().await.get(key).cloned().ok_or_else(|| {
            error(
                Kind::Stale,
                "The unused preparation expired. Reopen the reviewed plan.",
            )
        })
    }
    fn expire(&self, key: Pair, prepared: Arc<Mutex<Prepared>>, generation: Uuid) {
        let map = Arc::downgrade(&self.prepared);
        let weak = Arc::downgrade(&prepared);
        tokio::spawn(async move {
            tokio::time::sleep(TTL).await;
            if let (Some(map), Some(item)) = (map.upgrade(), weak.upgrade()) {
                let mut entries = map.lock().await;
                if entries.get(&key).is_some_and(|a| Arc::ptr_eq(a, &item))
                    && item.lock().await.generation == generation
                {
                    entries.remove(&key);
                }
            }
        });
    }
}

fn failure(err: MigrationError) -> Error {
    Error {
        kind: match err.kind {
            Failure::Stale => Kind::Stale,
            Failure::Denied => Kind::Denied,
            Failure::Limit => Kind::Limit,
            _ => Kind::Interrupted,
        },
        message: err.message,
        sqlstate: err.sqlstate,
    }
}
fn issue(s: &mut Status, e: Error) {
    s.phase = match e.kind {
        Kind::Denied => Phase::Denied,
        Kind::Stale => Phase::Stale,
        _ => Phase::Failed,
    };
    s.approval_id = None;
    s.message = e.message;
    s.sqlstate = e.sqlstate;
}
async fn current(snaps: &Snapshots, p: &Reviewed) -> Result<()> {
    let target = p.target.clone();
    snaps
        .local()?
        .call(move |db| comparison::migration::still_current(db, &target))
        .await
}
async fn prepare(snaps: &Snapshots, key: Pair, hash: String) -> Result<Status> {
    if let Some(s) = journal::recover(snaps, key.clone()).await? {
        return if s.plan_fingerprint == hash {
            Ok(s)
        } else {
            Err(stale())
        };
    }
    let plan = snaps
        .with_saved_pair(key.0.clone(), key.1.clone(), move |pair, db| {
            comparison::migration::application_plan(pair, db, &hash)
        })
        .await?;
    let mut map = snaps.apply.prepared.lock().await;
    if let Some(prep) = map.get(&key) {
        return Ok(prep.lock().await.status.clone());
    }
    if map.len() >= 8 {
        return Err(error(
            Kind::Limit,
            "Close an unused migration preparation before opening another.",
        ));
    }
    let generation = Uuid::new_v4();
    let status = plan.initial();
    let prep = Arc::new(Mutex::new(Prepared {
        plan: Arc::new(plan),
        status: status.clone(),
        live: None,
        writer: None,
        generation,
    }));
    map.insert(key.clone(), prep.clone());
    snaps.apply.expire(key, prep, generation);
    Ok(status)
}

#[tauri::command]
pub(crate) async fn migration_apply_status(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
) -> Result<Option<Status>> {
    let key = pair(reference_id, target_id)?;
    if let Some(s) = journal::recover(&snapshots, key.clone()).await? {
        return Ok(Some(s));
    }
    let item = snapshots.apply.prepared.lock().await.get(&key).cloned();
    match item {
        Some(item) => Ok(Some(item.lock().await.status.clone())),
        None => Ok(None),
    }
}
#[tauri::command]
pub(crate) async fn migration_apply_prepare(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
    plan_fingerprint: String,
) -> Result<Status> {
    prepare(&snapshots, pair(reference_id, target_id)?, plan_fingerprint).await
}
#[tauri::command]
pub(crate) async fn migration_apply_close(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
) -> Result<()> {
    if let Some(prep) = snapshots
        .apply
        .prepared
        .lock()
        .await
        .remove(&pair(reference_id, target_id)?)
    {
        let mut prep = prep.lock().await;
        prep.status.approval_id = None;
        prep.live = None;
        prep.writer = None;
    }
    Ok(())
}
#[tauri::command]
pub(crate) async fn migration_apply_connect(
    snapshots: tauri::State<'_, Snapshots>,
    profiles: tauri::State<'_, Profiles>,
    reference_id: String,
    target_id: String,
) -> Result<Status> {
    let key = pair(reference_id, target_id)?;
    if let Some(s) = journal::recover(&snapshots, key.clone()).await? {
        return Ok(s);
    }
    let item = snapshots.apply.get(&key).await?;
    let mut prep = item.lock().await;
    if matches!(prep.status.phase, Phase::Connected | Phase::Ready) {
        return Ok(prep.status.clone());
    }
    prep.live = None;
    prep.writer = None;
    prep.status = prep.plan.initial();
    match prep.plan.open(&profiles, true).await {
        Ok((live, route, authority)) => {
            Arc::make_mut(&mut prep.plan).authority = Some(authority);
            Arc::make_mut(&mut prep.plan).route = Some(route);
            prep.live = Some(live);
            prep.status.phase = Phase::Connected;
            prep.status.message =
                "Connected to the saved profile. Check the live target before approving SQL."
                    .into();
        }
        Err(e) => issue(&mut prep.status, e),
    }
    Ok(prep.status.clone())
}

async fn save_capture(
    snaps: &Snapshots,
    profiles: &Profiles,
    p: &Reviewed,
    capture: CapturedSchema,
) -> Result<SnapshotReceipt> {
    if capture.database != p.native.database
        || capture.role != p.native.role
        || capture.server != p.native.server
        || capture.database_oid != p.native.database_oid
        || capture.content.schema != p.native.schema
    {
        return Err(stale());
    }
    let owner = p.owner()?;
    let authority = p.authority.clone().ok_or_else(stale)?;
    let profiles = profiles.clone();
    let target = p.publish_target();
    snaps
        .local()?
        .call(move |db| {
            store::publish(
                db,
                Uuid::new_v4(),
                &target,
                &capture,
                &Switch::default(),
                || {
                    profiles
                        .check_migration_profile(owner, &authority)
                        .map_err(|_| stale())
                },
            )
        })
        .await
}
async fn drift_capture(
    snaps: &Snapshots,
    profiles: &Profiles,
    p: &Reviewed,
) -> Option<SnapshotReceipt> {
    let (mut live, _, _) = p.open(profiles, false).await.ok()?;
    let capture = datastratum_postgres::snapshot::capture(&mut live.session, &p.native.schema)
        .await
        .ok()?;
    save_capture(snaps, profiles, p, capture).await.ok()
}
#[tauri::command]
pub(crate) async fn migration_apply_check(
    snapshots: tauri::State<'_, Snapshots>,
    profiles: tauri::State<'_, Profiles>,
    reference_id: String,
    target_id: String,
) -> Result<Status> {
    let key = pair(reference_id, target_id)?;
    if let Some(s) = journal::recover(&snapshots, key.clone()).await? {
        return Ok(s);
    }
    let item = snapshots.apply.get(&key).await?;
    let mut prep = item.lock().await;
    let p = prep.plan.clone();
    let mut live = prep.live.take().ok_or_else(|| {
        error(
            Kind::Invalid,
            "Connect to the saved target before checking it.",
        )
    })?;
    prep.writer = None;
    prep.status = p.initial();
    let checked = async {
        p.policy(&profiles, true).await?;
        current(&snapshots, &p).await?;
        let w = migration::preflight(&mut live.session, &p.native, &p.steps)
            .await
            .map_err(failure)?;
        p.policy(&profiles, true).await?;
        Ok::<_, Error>(w)
    }
    .await;
    match checked {
        Ok(writer) => {
            prep.live = Some(live);
            prep.writer = Some(writer);
            prep.status.phase = Phase::Ready;
            prep.status.approval_id = Some(Uuid::new_v4().to_string());
            prep.status.message =
                "Live target, captured definitions, write access and step preconditions checked."
                    .into();
            prep.generation = Uuid::new_v4();
            snapshots.apply.expire(key, item.clone(), prep.generation);
        }
        Err(e) => {
            issue(&mut prep.status, e);
            if prep.status.phase == Phase::Stale {
                prep.status.fresh_target = drift_capture(&snapshots, &profiles, &p).await;
            }
        }
    }
    Ok(prep.status.clone())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn migration_apply_start<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    window: tauri::WebviewWindow<R>,
    reference_id: String,
    target_id: String,
    approval_id: String,
    plan_fingerprint: String,
    sql_hash: String,
    destructive_steps: Vec<u32>,
    statement_bound: Bound,
) -> Result<Status> {
    use tauri::Manager;
    worker::start(
        app.state::<crate::workspaces::Workspaces>().jobs(),
        &app.state::<Snapshots>(),
        &app.state::<Profiles>(),
        pair(reference_id, target_id)?,
        worker::Approval {
            id: approval_id,
            plan: plan_fingerprint,
            sql: sql_hash,
            destructive: destructive_steps,
            statement_bound,
        },
        window.label(),
    )
    .await
}
#[tauri::command]
pub(crate) async fn migration_apply_cancel(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
    run_id: String,
) -> Result<Status> {
    worker::cancel(&snapshots, pair(reference_id, target_id)?, run_id).await
}
#[tauri::command]
pub(crate) async fn migration_apply_verify(
    snapshots: tauri::State<'_, Snapshots>,
    profiles: tauri::State<'_, Profiles>,
    reference_id: String,
    target_id: String,
    run_id: String,
) -> Result<Status> {
    proof::verify(
        &snapshots,
        &profiles,
        pair(reference_id, target_id)?,
        run_id,
    )
    .await
}

async fn selected(snaps: &Snapshots, key: Pair) -> Result<Arc<Reviewed>> {
    if let Some((p, _)) = journal::payload(snaps, key.clone()).await? {
        return Ok(Arc::new(p));
    }
    Ok(snaps.apply.get(&key).await?.lock().await.plan.clone())
}

#[tauri::command]
pub(crate) async fn migration_apply_sql(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
    plan_fingerprint: String,
    offset: u32,
) -> Result<MigrationSqlPage> {
    let key = pair(reference_id.clone(), target_id.clone())?;
    if let Some(page) =
        journal::sql_page(&snapshots, key.clone(), plan_fingerprint.clone(), offset).await?
    {
        return Ok(page);
    }
    let plan = snapshots.apply.get(&key).await?.lock().await.plan.clone();
    if plan.fingerprint != plan_fingerprint {
        return Err(stale());
    }
    let start = offset as usize;
    if start >= plan.sql.len() || !plan.sql.is_char_boundary(start) {
        return Err(error(Kind::Invalid, "Invalid SQL byte offset."));
    }
    let mut end = (start + 32768).min(plan.sql.len());
    while !plan.sql.is_char_boundary(end) {
        end -= 1
    }
    Ok(MigrationSqlPage {
        reference_id,
        target_id,
        plan_fingerprint,
        offset,
        text: plan.sql[start..end].into(),
        next_offset: (end < plan.sql.len()).then_some(end as u32),
    })
}
#[tauri::command]
pub(crate) async fn migration_apply_evidence(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
    section: Section,
    offset: u32,
) -> Result<EvidencePage> {
    proof::page(&snapshots, pair(reference_id, target_id)?, section, offset).await
}

#[cfg(test)]
mod tests;
