//! Desktop-only single-use approval for a provider's immutable PostgreSQL staging index proposal.
mod commands;
mod store;
#[cfg(test)]
mod tests;
mod worker;
pub(crate) use commands::*;

use crate::{
    ai_context::source::Source,
    private_state::clock::{Clock, Deadline},
    profiles::Profiles,
    workbench::Workbench,
};
use datastratum_core::{IndexPhase, IndexPlanNode, IndexProposal};
use datastratum_postgres::{administration::Identity, index_proposal as driver};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use store::{Record, Store};
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const UNAVAILABLE: &str = "This proposal is unavailable for the selected connection.";
const STALE: &str = "The reviewed connection, session, role or policy changed.";
const POLICY: &str = "postgres-staging-btree-v1";
const DECIDED: &str = "This proposal no longer accepts an approval. Check its receipt.";
const EXPIRED: &str = "The five-minute review period ended.";
const CHECK_PREVIOUS: &str = "A previous proposal for this index is running or awaits verification. Open its receipt and check the original outcome before requesting this index again.";

#[derive(Serialize, Deserialize)]
struct Intent {
    id: String,
    turn: String,
    profile: String,
    revision: u32,
    session: String,
    connection: String,
    environment: String,
    authority: String,
    #[serde(default)]
    endpoint: String,
    native: Identity,
    metadata_authority: [u8; 32],
    deadline: Deadline,
    policy: String,
    writer_key: i64,
    review: driver::Review,
}

async fn metadata_authority(
    source: &Source,
    live: &mut crate::profile_network::LiveDatabase,
    spec: &driver::Spec,
) -> Result<[u8; 32]> {
    let mut names = vec![
        spec.projection.clone(),
        spec.equality.clone(),
        spec.ordering.clone(),
    ];
    names.sort();
    names.dedup();
    source
        .observe(live, &spec.schema, &spec.table, Some(&names))
        .await?
        .scope(&names)?
        .fingerprint()
}

fn endpoint_key(fields: &datastratum_core::ProfileFields) -> Result<String> {
    let host = |name: &str| name.trim_end_matches('.').to_ascii_lowercase();
    let bastion = fields.ssh.as_ref().map(|ssh| (host(&ssh.host), ssh.port));
    let route = (host(&fields.host), fields.port, &fields.database, bastion);
    let bytes = serde_json::to_vec(&route).map_err(|_| UNAVAILABLE)?;
    Ok(store::hash(&bytes))
}

impl Intent {
    fn matches(&self, source: &Source) -> bool {
        self.revision == source.target.connection_revision && self.can_verify(source)
    }
    fn can_verify(&self, source: &Source) -> bool {
        self.saved_route(source) && self.native == source.native
    }
    fn saved_route(&self, source: &Source) -> bool {
        self.profile == source.target.connection_id
            && self.revision <= source.target.connection_revision
            && self.environment == source.target.environment
            && self.authority == source.authority
            && self.native.database == source.native.database
            && self.native.login == source.native.login
            && self.policy == POLICY
    }
}

pub(crate) struct IndexProposals {
    directory: PathBuf,
    clock: Clock,
    workers: worker::Workers,
    store: Mutex<Option<Store>>,
    slots: std::sync::Arc<tokio::sync::Semaphore>,
    /// Approved index proposals being created, from their approval until their outcome is
    /// recorded, with the window that approved each. Quitting asks about them.
    pub(crate) running: crate::running_work::Registry,
    #[cfg(all(test, feature = "fixtures"))]
    faults: tests::Faults,
}
impl IndexProposals {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            clock: Clock::new(),
            workers: Default::default(),
            store: Mutex::default(),
            slots: std::sync::Arc::new(tokio::sync::Semaphore::new(4)),
            running: Default::default(),
            #[cfg(all(test, feature = "fixtures"))]
            faults: Default::default(),
        }
    }
    fn with_store<T>(&self, f: impl FnOnce(&mut Store) -> Result<T>) -> Result<T> {
        let mut guard = self.store.lock().map_err(|_| UNAVAILABLE)?;
        if guard.is_none() {
            *guard = Some(Store::open(&self.directory)?);
        }
        f(guard.as_mut().ok_or(UNAVAILABLE)?)
    }

    /// Only the native assistant transport calls this after validating its typed tool response.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn register_guarded(
        &self,
        source: &Source,
        w: &Workbench,
        p: &Profiles,
        turn_id: &str,
        expected_metadata: [u8; 32],
        review: driver::Review,
        authorize: impl FnOnce(&mut dyn FnMut() -> Result<IndexProposal>) -> Result<IndexProposal>
        + Send,
    ) -> Result<IndexProposal> {
        let turn = Uuid::parse_str(turn_id)
            .map_err(|_| UNAVAILABLE)?
            .to_string();
        let id = Uuid::new_v4();
        let writer_key = i64::from_be_bytes(id.as_bytes()[..8].try_into().unwrap());
        source.check(w, p).await?;
        let mut reader = source.connect_live(w).await?;
        let metadata_authority = metadata_authority(source, &mut reader, &review.spec).await?;
        if expected_metadata != metadata_authority {
            return Err(STALE.into());
        }
        let owner = source.owner;
        let endpoint = p
            .run(move |r| endpoint_key(&r.migration_profile(owner)?.1))
            .await?;
        let ttl = Duration::from_secs(300);
        #[cfg(all(test, feature = "fixtures"))]
        let ttl = if self
            .faults
            .expire
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            Duration::ZERO
        } else {
            ttl
        };
        let intent = Intent {
            id: id.to_string(),
            turn,
            profile: source.owner.to_string(),
            revision: source.target.connection_revision,
            session: source.target.session_id.clone(),
            connection: source.target.connection_name.clone(),
            environment: source.target.environment.clone(),
            authority: source.authority.clone(),
            endpoint,
            native: source.native.clone(),
            metadata_authority,
            deadline: self.clock.deadline(self.clock.now()?, ttl),
            policy: POLICY.into(),
            writer_key,
            review,
        };
        source
            .with_authority(w, p, || {
                authorize(&mut || {
                    self.with_store(|store| {
                        let id = store.insert(&intent)?;
                        self.view(store.get(&id)?)
                    })
                })
            })
            .await
    }

    fn remaining(&self, r: &Record) -> Result<u32> {
        Ok(self
            .clock
            .remaining(&r.intent.deadline, self.clock.now()?)
            .div_ceil(1000)
            .min(300) as u32)
    }

    fn read(&self, id: &str) -> Result<Record> {
        Uuid::parse_str(id).map_err(|_| UNAVAILABLE)?;
        self.with_store(|s| {
            let r = s.get(id)?;
            if matches!(r.stage.as_str(), "running" | "checking") && !self.workers.has(id)? {
                let (next, note) = if r.stage == "running" {
                    ("unknown", "The worker stopped after approval consumption. Verify before considering a new proposal.")
                } else {
                    ("stale", "The approval worker stopped before dispatch.")
                };
                s.advance(id, &r.stage, next, "desktop recovery", note)?;
                return s.get(id);
            }
            if r.stage == "review" && self.remaining(&r)? == 0 {
                s.advance(id, "review", "expired", "desktop policy", EXPIRED)?;
                return s.get(id);
            }
            Ok(r)
        })
    }

    fn view(&self, r: Record) -> Result<IndexProposal> {
        use IndexPhase::*;
        let phase = match r.stage.as_str() {
            "review" => Review,
            "checking" | "running" => Running,
            "declined" => Declined,
            "expired" => Expired,
            "production" => Production,
            "changed" => Changed,
            "stale" => Stale,
            "ack" => Ack,
            "unknown" => Unknown,
            "verified" => Verified,
            "observed" => Observed,
            "absent" => Absent,
            "conflict" => Conflict,
            "busy" => Busy,
            "unavailable" => Unavailable,
            "failed" => Failed,
            _ => return Err(UNAVAILABLE.into()),
        };
        let remaining_seconds = if phase == Review {
            self.remaining(&r)?
        } else {
            0
        };
        let i = r.intent;
        let review = i.review;
        let spec = review.spec;
        Ok(IndexProposal {
            id: i.id,
            turn_id: i.turn,
            digest: r.digest,
            connection_name: i.connection,
            connection_revision: i.revision.to_string(),
            environment: i.environment,
            database: i.native.database,
            schema: spec.schema,
            table: spec.table,
            writer: driver::WRITER.into(),
            planner: driver::READER.into(),
            index_name: spec.index,
            sql: review.sql,
            query: review.query,
            parameter_type: "bigint".into(),
            parameter_value: spec.value.to_string(),
            phase,
            remaining_seconds,
            message: r.message,
            events: r.events,
            plan: review
                .plan
                .into_iter()
                .map(|n| IndexPlanNode {
                    depth: n.depth,
                    node: n.node,
                    rows: n.rows.to_string(),
                    cost: n.cost.to_string(),
                })
                .collect(),
        })
    }
    fn advance(&self, id: &str, from: &str, to: &str, actor: &str, note: &str) -> Result<()> {
        if !self.with_store(|s| s.advance(id, from, to, actor, note))? {
            return Err(DECIDED.into());
        }
        Ok(())
    }

    fn decide(
        &self,
        id: &str,
        digest: &str,
        session: &str,
        to: &str,
        note: &str,
    ) -> Result<IndexProposal> {
        self.with_store(|s| {
            let r = s.get(id)?;
            if r.intent.session != session
                || r.digest != digest
                || r.intent.policy != POLICY
                || r.intent.environment != "Staging"
            {
                return Err(UNAVAILABLE.into());
            }
            if r.stage != "review" {
                return Err(DECIDED.into());
            }
            if self.remaining(&r)? == 0 {
                s.advance(id, "review", "expired", "desktop policy", EXPIRED)?;
                return Err(EXPIRED.into());
            }
            if to == "checking" && s.pending_index(&r.intent)? {
                s.advance(id, "review", "stale", "desktop policy", CHECK_PREVIOUS)?;
                return Err(CHECK_PREVIOUS.into());
            }
            if !s.advance(id, "review", to, "desktop reviewer", note)? {
                return Err(DECIDED.into());
            }
            self.view(s.get(id)?)
        })
    }

    fn consume(&self, id: &str) -> Result<()> {
        self.with_store(|s| {
            let r = s.get(id)?;
            if r.stage != "checking" {
                return Err(DECIDED.into());
            }
            if self.remaining(&r)? == 0 {
                s.advance(id, "checking", "expired", "desktop policy", EXPIRED)?;
                return Err(EXPIRED.into());
            }
            if !s.advance(
                id,
                "checking",
                "running",
                "desktop broker",
                "Approval consumed for one transactional index build.",
            )? {
                return Err(DECIDED.into());
            }
            Ok(())
        })
    }
}
