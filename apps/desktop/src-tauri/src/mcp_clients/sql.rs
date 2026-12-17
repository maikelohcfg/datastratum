//! SQL query grants: an external MCP client submits its own statements to the
//! natively enforced restricted read service for one saved connection.
//!
//! Authority model:
//! - A grant binds one paired client, its single live bridge session, and one
//!   saved connection by id, revision and profile authority hash. A fresh
//!   dedicated reader must match the native identity of the selected desktop
//!   session. Submitted SQL runs only on the dedicated reader.
//! - The operator first inspects the login natively. Write, administrative
//!   and cross-session visibility privileges need an explicit acknowledgement.
//! - Connections labelled production are refused unless the operator enables
//!   SQL grants for that connection revision in this desktop process.
//! - Results wait for the operator unless the grant opted into automatic
//!   release within its caps. Expiry, revocation, a profile change or a
//!   session end cancels running statements and withdraws undelivered results.
//! - Writes are not possible through this path; staging changes keep their
//!   own proposal and one-time desktop approval.
pub(super) mod commands;
mod dispatch;
#[cfg(test)]
mod tests;
pub(super) use dispatch::{flushed, inspect_scope, invoke, recheck_review, scope_engine};

use super::*;
use crate::workbench::ai_catalog::CatalogBinding;
use datastratum_application::restricted_read::{
    RestrictedOperation, RestrictedOutput, statement_digest,
};
use datastratum_core::{
    McpAccessOptions, McpGrantDuration, McpSqlGrant, McpSqlResult, McpSqlReview, ProfileEngine,
    ProfileEnvironment, RestrictedEngine, RestrictedIdentity, RestrictedReadCaps,
    RestrictedReadError,
};
use serde_json::json;
use std::collections::HashSet;
use tokio::sync::watch;

pub(super) const CHANGED: &str =
    "The SQL grant, its connection or the reviewed login changed. Inspect the connection again.";
const MAX_GRANTS: usize = 256;
const MAX_REVIEWS: usize = 8;
const MAX_PENDING: usize = 4;
/// Failed statements a review-mode grant may accumulate before it suspends.
/// Error codes are data; this bounds how much a client can probe through them.
/// Only failures from prepare onwards count; see [`client_caused`].
pub(super) const FAILURE_BUDGET: u32 = 8;
/// A failed statement under per-result review returns only this code until the
/// operator releases the native codes.
const HELD_FOR_REVIEW: &str = "held_for_review";
const SUSPENDED: &str =
    "This SQL grant is suspended after repeated failures. The operator can resume it.";
const MAX_RESULTS: usize = 32;
const REVIEW_LIFE: Duration = Duration::from_secs(300);
const RESULT_LIFE: Duration = Duration::from_secs(3600);
const HANDOFF: Duration = Duration::from_secs(20);
/// Below the bridge's 512 KiB session frame, with room for the reply envelope.
const MAX_PAYLOAD: usize = 500 * 1024;

#[derive(Clone)]
struct NativeSqlBinding {
    scope: CatalogBinding,
    postgres: Option<datastratum_postgres::administration::Identity>,
}

#[derive(Clone)]
pub(super) struct Review {
    pub(super) view: McpSqlReview,
    binding: Option<NativeSqlBinding>,
    session: String,
    owner: Uuid,
    engine: RestrictedEngine,
    database: String,
    opened: Instant,
}

impl Review {
    pub(super) fn check_acknowledgement(&self, acknowledge_write: bool) -> Result<()> {
        let identity = &self.view.identity;
        if !acknowledge_write
            && (identity.can_write || identity.superuser || identity.reads_other_sessions)
        {
            return Err(
                "Acknowledge the reviewed SQL login’s elevated privileges before granting access."
                    .into(),
            );
        }
        Ok(())
    }
}

pub(super) struct Grant {
    pub(super) view: McpSqlGrant,
    binding: Option<NativeSqlBinding>,
    pub(in crate::mcp_clients) identity: RestrictedIdentity,
    session: String,
    owner: Uuid,
    deadline: watch::Sender<Deadline>,
    cancel: watch::Sender<bool>,
}

pub(super) struct Limits {
    duration: McpGrantDuration,
    caps: RestrictedReadCaps,
    automatic_release: bool,
    acknowledge_write: bool,
}

impl Limits {
    pub(super) fn guided(options: &McpAccessOptions, acknowledge_write: bool) -> Self {
        Self {
            duration: options.minutes,
            caps: options.caps,
            automatic_release: options.automatic_release,
            acknowledge_write,
        }
    }
}

impl Grant {
    pub(super) fn issuance_receipt(&self) -> (Audit, &'static str, usize) {
        let outcome = if self.view.automatic_release {
            "SQL query grant issued with automatic release within caps"
        } else {
            "SQL query grant issued with per-result review"
        };
        (
            audit(&self.view.client_id, self, None, "execute_read_query"),
            outcome,
            0,
        )
    }

    fn change_duration(
        &mut self,
        duration: McpGrantDuration,
        deadline: &Deadline,
        expires_at: Option<String>,
    ) {
        self.view.duration = duration;
        self.view.expires_at = expires_at;
        self.deadline.send_replace(deadline.clone());
    }
}

pub(super) struct Entry {
    pub(super) view: McpSqlResult,
    session: String,
    client: String,
    owner: Uuid,
    revision: u32,
    release_deadline: Option<Deadline>,
    dispatched: Option<Instant>,
}

impl Entry {
    fn release_current(&self, clock: &Clock, now: Now) -> bool {
        self.release_deadline
            .as_ref()
            .is_none_or(|deadline| clock.remaining(deadline, now) > 0)
    }
}

#[derive(Default)]
pub(super) struct Sql {
    reviews: HashMap<String, Review>,
    pub(super) grants: HashMap<String, Grant>,
    pub(super) results: Vec<Entry>,
    production: HashSet<(Uuid, u32)>,
    pending_failures: HashMap<String, (u32, Audit)>,
}

impl Sql {
    pub(super) fn current(&self, session: &str) -> bool {
        self.grants
            .values()
            .any(|g| g.session == session && open(&g.view.status))
            || self.results.iter().any(|e| {
                e.session == session
                    && matches!(
                        e.view.status.as_str(),
                        "running" | "pendingReview" | "released" | "dispatched"
                    )
            })
    }
}

fn audit(client: &str, g: &Grant, result: Option<&str>, tool: &'static str) -> Audit {
    Audit {
        client: client.into(),
        grant: g.view.id.clone(),
        profile: g.owner.to_string(),
        revision: g.view.connection_revision,
        operation: result.map(str::to_owned),
        tool: Some(tool),
    }
}

fn entry_audit(e: &Entry) -> Audit {
    Audit {
        client: e.client.clone(),
        grant: e.view.grant_id.clone(),
        profile: e.owner.to_string(),
        revision: e.revision,
        operation: Some(e.view.id.clone()),
        tool: Some(if e.view.operation == "explain" {
            "explain_query"
        } else {
            "execute_read_query"
        }),
    }
}

pub(super) fn restricted_engine(engine: ProfileEngine) -> Option<RestrictedEngine> {
    match engine {
        ProfileEngine::Postgresql => Some(RestrictedEngine::Postgresql),
        ProfileEngine::Mysql => Some(RestrictedEngine::Mysql),
        ProfileEngine::Mariadb => Some(RestrictedEngine::Mariadb),
        // Structured reads only: no arbitrary query language is accepted.
        ProfileEngine::Mongodb
        | ProfileEngine::Redis
        | ProfileEngine::Valkey
        | ProfileEngine::Sqlserver => None,
    }
}

pub(super) fn engine_name(engine: ProfileEngine) -> &'static str {
    match engine {
        ProfileEngine::Postgresql => "postgresql",
        ProfileEngine::Mysql => "mysql",
        ProfileEngine::Mariadb => "mariadb",
        ProfileEngine::Sqlserver => "sqlserver",
        ProfileEngine::Mongodb => "mongodb",
        ProfileEngine::Redis => "redis",
        ProfileEngine::Valkey => "valkey",
    }
}

/// What the client receives for a released result. Error messages stay local.
fn released_payload(
    id: &str,
    g: &McpSqlGrant,
    digest: &str,
    out: &RestrictedOutput,
) -> Result<String> {
    let payload = match out {
        RestrictedOutput::Rows(r) => json!({
            "result": id,
            "status": "released",
            "operation": "execute",
            "engine": g.engine,
            "database": g.database,
            "role": g.role,
            "statement": digest,
            "columns": r.columns,
            "rows": r.rows,
            "rowCount": r.row_count,
            "truncated": r.truncated,
            "limits": g.caps,
            "elapsedMs": r.elapsed_ms,
        })
        .to_string(),
        RestrictedOutput::Plan(p) => {
            // Embed the engine's JSON plan verbatim after checking it is JSON.
            serde_json::from_str::<serde::de::IgnoredAny>(&p.plan_json).map_err(|_| CHANGED)?;
            let head = json!({
                "result": id,
                "status": "released",
                "operation": "explain",
                "estimateOnly": true,
                "engine": g.engine,
                "database": g.database,
                "role": g.role,
                "statement": digest,
                "elapsedMs": p.elapsed_ms,
            })
            .to_string();
            format!("{},\"plan\":{}}}", &head[..head.len() - 1], p.plan_json)
        }
    };
    if payload.len() > MAX_PAYLOAD {
        return Err("The result exceeds the delivery limit. Lower the byte cap.".into());
    }
    Ok(payload)
}

fn failed_payload(id: &str, digest: &str, e: &RestrictedReadError) -> String {
    coded_payload(id, digest, e.kind.code(), e)
}

fn coded_payload(id: &str, digest: &str, code: &str, e: &RestrictedReadError) -> String {
    json!({
        "result": id,
        "status": "failed",
        "statement": digest,
        "error": {"code": code, "sqlstate": e.sqlstate, "nativeCode": e.native_code},
    })
    .to_string()
}

/// Whether a failure spends the client's budget. The rule is by phase, not by
/// error code, because a statement can choose which error it raises: a failure
/// before the statement reaches the server (opening the dedicated connection,
/// a closed desktop connection, beginning the read-only transaction, the
/// eligibility check) or while writing the audit event cannot depend on the
/// statement and does not count. Every failure from prepare onwards counts,
/// whatever its kind or native code, except cancellation by the operator.
pub(super) fn client_caused(e: &RestrictedReadError) -> bool {
    e.kind != datastratum_core::RestrictedReadErrorKind::Cancelled && !e.infrastructure
}

/// The result was produced within the caps but exceeds what one delivery frame carries.
const RESULT_TOO_LARGE: &str = "result_too_large";

/// A grant that still exists for its client, though perhaps suspended.
fn open(status: &str) -> bool {
    matches!(status, "active" | "suspended")
}

fn held_payload(id: &str, digest: &str) -> String {
    json!({
        "result": id,
        "status": "failed",
        "statement": digest,
        "error": {"code": HELD_FOR_REVIEW, "sqlstate": null, "nativeCode": null},
    })
    .to_string()
}

fn status_payload(id: &str, status: &str) -> String {
    json!({"result": id, "status": status}).to_string()
}

fn find<'a>(results: &'a mut [Entry], session: &str, id: &str) -> Result<&'a mut Entry> {
    results
        .iter_mut()
        .find(|e| e.view.id == id && e.session == session)
        .ok_or_else(|| CHANGED.into())
}

/// The admitted grant, captured under the registry lock for one call.
pub(super) struct Admitted {
    pub client: String,
    pub grant: McpSqlGrant,
    pub owner: Uuid,
    binding: Option<NativeSqlBinding>,
    identity: RestrictedIdentity,
    pub result: String,
    pub digest: String,
    pub cancel: watch::Receiver<bool>,
    deadline: watch::Receiver<Deadline>,
}

impl Registry {
    fn sql_client(&self, session: &str) -> Result<&str> {
        let owner = self.sessions.get(session).ok_or(UNPAIRED)?;
        self.clients
            .get(owner)
            .filter(|c| c.view.connected && matches!(c.view.status.as_str(), "active" | "paired"))
            .ok_or(UNPAIRED)?;
        Ok(owner)
    }

    fn suspended(&self, session: &str, id: &str) -> bool {
        self.sql
            .grants
            .get(id)
            .is_some_and(|g| g.session == session && g.view.status == "suspended")
    }

    fn live_grant(&self, session: &str, id: &str, clock: &Clock, now: Now) -> Result<&Grant> {
        let client = self.sql_client(session)?;
        let g = self
            .sql
            .grants
            .get(id)
            .filter(|g| {
                g.session == session
                    && g.view.client_id == client
                    && g.view.status == "active"
                    && clock.remaining(&g.deadline.borrow(), now) > 0
            })
            .ok_or(CHANGED)?;
        if g.view.environment == ProfileEnvironment::Production
            && !self
                .sql
                .production
                .contains(&(g.owner, g.view.connection_revision))
        {
            return Err(CHANGED.into());
        }
        Ok(g)
    }

    /// Admit one call: the grant must be this session's, active and unexpired.
    pub(super) fn admit_sql(
        &mut self,
        session: &str,
        grant: &str,
        operation: RestrictedOperation,
        sql: &str,
        clock: &Clock,
        now: Now,
    ) -> Result<Admitted> {
        if self.suspended(session, grant) {
            return Err(SUSPENDED.into());
        }
        let g = match self.live_grant(session, grant, clock, now) {
            Ok(g) => g,
            Err(e) => {
                if let Ok(client) = self.sql_client(session) {
                    let client = client.to_owned();
                    self.store.event(&client, "SQL request denied", 0)?;
                }
                return Err(e);
            }
        };
        self.check_sql_result_capacity(grant)?;
        let result = new_id();
        let digest = statement_digest(sql);
        let admitted = Admitted {
            client: g.view.client_id.clone(),
            grant: g.view.clone(),
            owner: g.owner,
            binding: g.binding.clone(),
            identity: g.identity.clone(),
            result: result.clone(),
            digest: digest.clone(),
            cancel: g.cancel.subscribe(),
            deadline: g.deadline.subscribe(),
        };
        let entry = Entry {
            view: McpSqlResult {
                id: result,
                grant_id: g.view.id.clone(),
                client_label: g.view.client_label.clone(),
                connection_name: g.view.connection_name.clone(),
                operation: operation.name().into(),
                sql: sql.into(),
                statement_digest: digest,
                status: "running".into(),
                payload_json: String::new(),
                row_count: 0,
                truncated: None,
                result: None,
                plan_json: None,
                error: None,
            },
            session: session.into(),
            client: g.view.client_id.clone(),
            owner: g.owner,
            revision: g.view.connection_revision,
            release_deadline: None,
            dispatched: None,
        };
        self.store
            .scoped(&entry_audit(&entry), "SQL request admitted", 0)?;
        self.sql.results.push(entry);
        Ok(admitted)
    }

    fn check_sql_result_capacity(&self, grant: &str) -> Result<()> {
        let pending = self
            .sql
            .results
            .iter()
            .filter(|entry| {
                entry.view.grant_id == grant
                    && matches!(
                        entry.view.status.as_str(),
                        "running" | "pendingReview" | "released"
                    )
            })
            .count();
        if pending >= MAX_PENDING {
            return Err("Review or decline the pending SQL results first.".into());
        }
        Ok(())
    }

    /// Publish the outcome of an executed call while holding the registry lock.
    pub(super) fn finish_sql(
        &mut self,
        session: &str,
        a: &Admitted,
        outcome: std::result::Result<RestrictedOutput, RestrictedReadError>,
        clock: &Clock,
        now: Now,
    ) -> Result<String> {
        let remaining = self
            .live_grant(session, &a.grant.id, clock, now)
            .map_or(0, |grant| clock.remaining(&grant.deadline.borrow(), now));
        let entry = find(&mut self.sql.results, session, &a.result)?;
        if entry.view.status != "running" {
            return Err(CHANGED.into());
        }
        if remaining == 0 {
            entry.view.status = "withdrawn".into();
            let audit = entry_audit(entry);
            self.store
                .scoped(&audit, "SQL result withdrawn before release", 0)?;
            return Err(CHANGED.into());
        }
        let hold = Duration::from_millis(remaining.min(RESULT_LIFE.as_millis() as u64));
        entry.release_deadline = Some(clock.deadline(now, hold));
        let failure = match outcome {
            Ok(out) => match released_payload(&a.result, &a.grant, &a.digest, &out) {
                Ok(payload) => Ok((out, payload)),
                Err(message) => {
                    let error = RestrictedReadError::new(
                        datastratum_core::RestrictedReadErrorKind::TooLarge,
                        message,
                    );
                    let payload = coded_payload(&a.result, &a.digest, RESULT_TOO_LARGE, &error);
                    Err((error, payload))
                }
            },
            Err(error) => {
                // Only the error kind and native codes ever cross to the client.
                let payload = failed_payload(&a.result, &a.digest, &error);
                Err((error, payload))
            }
        };
        let (out, payload) = match failure {
            Ok(done) => done,
            Err((error, payload)) => {
                let counts = client_caused(&error);
                // The payload is kept so a repeated fetch returns the same frame.
                entry.view.error = Some(error);
                entry.view.payload_json = payload.clone();
                let audit = entry_audit(entry);
                if a.grant.automatic_release {
                    self.store.scoped(
                        &audit,
                        "SQL failure codes approved for automatic release",
                        0,
                    )?;
                    if !self.confirm_sql_handoff(
                        session,
                        &a.result,
                        &a.grant.id,
                        clock,
                        clock.now().ok(),
                    )? {
                        return Err(CHANGED.into());
                    }
                    find(&mut self.sql.results, session, &a.result)?.view.status = "failed".into();
                    return Ok(payload);
                }
                // Error codes can encode held data (for example a division by
                // zero chosen by a secret's value). Hold them for review.
                entry.view.status = "pendingReview".into();
                self.store
                    .scoped(&audit, "SQL failure held for operator review", 0)?;
                if counts {
                    self.count_failure(&a.grant.id)?;
                }
                return Ok(held_payload(&a.result, &a.digest));
            }
        };
        match &out {
            RestrictedOutput::Rows(r) => {
                entry.view.row_count = r.row_count;
                entry.view.truncated = r.truncated;
                entry.view.result = Some(r.clone());
            }
            RestrictedOutput::Plan(p) => entry.view.plan_json = Some(p.plan_json.clone()),
        }
        entry.view.payload_json = payload.clone();
        let rows = entry.view.row_count as usize;
        if a.grant.automatic_release {
            let audit = entry_audit(entry);
            self.store.scoped(
                &audit,
                "SQL result approved for automatic release within caps",
                rows,
            )?;
            if !self.confirm_sql_handoff(
                session,
                &a.result,
                &a.grant.id,
                clock,
                clock.now().ok(),
            )? {
                return Err(CHANGED.into());
            }
            let entry = find(&mut self.sql.results, session, &a.result)?;
            entry.view.status = "dispatched".into();
            entry.dispatched = Some(Instant::now());
            Ok(payload)
        } else {
            entry.view.status = "pendingReview".into();
            let audit = entry_audit(entry);
            self.store
                .scoped(&audit, "SQL result awaiting operator review", rows)?;
            Ok(
                json!({"result": a.result, "status": "pending_review", "statement": a.digest})
                    .to_string(),
            )
        }
    }

    /// A client polls for its own result. A released result is dispatched once.
    pub(super) fn fetch_sql(
        &mut self,
        session: &str,
        id: &str,
        verified: bool,
        clock: &Clock,
        now: Now,
    ) -> Result<String> {
        self.sql_client(session)?;
        let grant = self
            .sql
            .results
            .iter()
            .find(|e| e.view.id == id && e.session == session)
            .ok_or(CHANGED)?
            .view
            .grant_id
            .clone();
        let active = self.live_grant(session, &grant, clock, now).is_ok();
        // A suspended grant keeps its results for the operator's decision.
        let suspended = self.suspended(session, &grant);
        let entry = find(&mut self.sql.results, session, id)?;
        if Self::should_withdraw(entry, &grant) && !entry.release_current(clock, now) {
            Self::withdraw(entry);
            self.store
                .scoped(&entry_audit(entry), "SQL result review expired", 0)?;
            return Ok(status_payload(id, "withdrawn"));
        }
        match entry.view.status.as_str() {
            "released" | "pendingReview" | "running" if suspended => {
                Ok(status_payload(id, "pending_review"))
            }
            "released" | "failed" if active && !verified => {
                Ok(status_payload(id, "pending_review"))
            }
            "released" if active => {
                let payload = entry.view.payload_json.clone();
                let rows = entry.view.row_count as usize;
                let audit = entry_audit(entry);
                self.store
                    .scoped(&audit, "SQL reviewed result authorized for dispatch", rows)?;
                if !self.confirm_sql_handoff(session, id, &grant, clock, clock.now().ok())? {
                    return Ok(status_payload(id, "withdrawn"));
                }
                let entry = find(&mut self.sql.results, session, id)?;
                entry.view.status = "dispatched".into();
                entry.dispatched = Some(Instant::now());
                Ok(payload)
            }
            "released" | "pendingReview" | "running" if !active => {
                Self::withdraw(entry);
                let audit = entry_audit(entry);
                self.store.scoped(&audit, "SQL result withdrawn", 0)?;
                Ok(status_payload(id, "withdrawn"))
            }
            "pendingReview" | "running" => Ok(status_payload(id, "pending_review")),
            "failed" if active => {
                let payload = entry.view.payload_json.clone();
                if self.confirm_sql_handoff(session, id, &grant, clock, clock.now().ok())? {
                    Ok(payload)
                } else {
                    Ok(status_payload(id, "withdrawn"))
                }
            }
            "failed" if suspended => Ok(status_payload(id, "pending_review")),
            "failed" => Ok(status_payload(id, "withdrawn")),
            "declined" | "withdrawn" => Ok(status_payload(id, &entry.view.status)),
            _ => Ok(status_payload(id, "delivered")),
        }
    }

    /// The registry and desktop authority stay held during serialization and
    /// the audit write. Refresh elapsed time before transferring the payload.
    fn confirm_sql_handoff(
        &mut self,
        session: &str,
        id: &str,
        grant: &str,
        clock: &Clock,
        now: Option<Now>,
    ) -> Result<bool> {
        let live = now.is_some_and(|now| self.live_grant(session, grant, clock, now).is_ok());
        let entry = find(&mut self.sql.results, session, id)?;
        if live && now.is_some_and(|now| entry.release_current(clock, now)) {
            return Ok(true);
        }
        Self::withdraw(entry);
        let audit = entry_audit(entry);
        self.store
            .scoped(&audit, "SQL result withdrawn before release", 0)?;
        Ok(false)
    }

    pub(super) fn sql_flushed(&mut self, session: &str, id: &str) -> Result<()> {
        let entry = find(&mut self.sql.results, session, id)?;
        if !matches!(entry.view.status.as_str(), "dispatched" | "uncertain") {
            return Err(CHANGED.into());
        }
        entry.view.status = "delivered".into();
        entry.dispatched = None;
        // The data stays in memory only until it is delivered.
        entry.view.payload_json.clear();
        entry.view.result = None;
        entry.view.plan_json = None;
        let rows = entry.view.row_count as usize;
        let audit = entry_audit(entry);
        self.store
            .scoped(&audit, "SQL result delivered to STDIO", rows)
    }

    pub(super) fn discover_sql(&self, session: &str, clock: &Clock, now: Now) -> Result<String> {
        let client = self.sql_client(session)?;
        let grants: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|g| g.session == session && g.view.client_id == client)
            .filter(|g| self.live_grant(session, &g.view.id, clock, now).is_ok())
            .map(|g| {
                let guided = self.sql_share(session, &g.view.id);
                let operations = ["execute_read_query", "explain_query", "get_query_result"]
                    .into_iter()
                    .filter(|operation| {
                        guided.as_ref().is_none_or(|share| {
                            share.view.operations.iter().any(|name| name == operation)
                        })
                    })
                    .collect::<Vec<_>>();
                json!({
                    "grant": g.view.id,
                    "engine": g.view.engine,
                    "database": g.view.database,
                    "role": g.view.role,
                    "queryMode": if datastratum_core::approved::restricted_select(&g.identity) {
                        "restrictedSelect"
                    } else { "readOnly" },
                    "environment": g.view.environment,
                    "limits": g.view.caps,
                    "automaticRelease": g.view.automatic_release,
                    "duration": g.view.duration,
                    "expiresAt": g.view.expires_at,
                    "operations": operations,
                })
            })
            .collect();
        Ok(json!({"grants": grants}).to_string())
    }

    fn withdraw(entry: &mut Entry) {
        entry.view.status = "withdrawn".into();
        entry.view.payload_json.clear();
        entry.view.result = None;
        entry.view.plan_json = None;
        entry.view.error = None;
    }

    fn should_withdraw(entry: &Entry, grant: &str) -> bool {
        entry.view.grant_id == grant
            && matches!(
                entry.view.status.as_str(),
                "running" | "pendingReview" | "released" | "failed"
            )
    }

    pub(super) fn sql_retirement(
        &self,
        id: &str,
        event: &'static str,
    ) -> Vec<(Audit, &'static str, usize)> {
        let Some(grant) = self.sql.grants.get(id).filter(|g| open(&g.view.status)) else {
            return Vec::new();
        };
        let mut receipts = vec![(
            audit(&grant.view.client_id, grant, None, "execute_read_query"),
            event,
            0,
        )];
        receipts.extend(
            self.sql
                .results
                .iter()
                .filter(|entry| Self::should_withdraw(entry, id))
                .map(|entry| (entry_audit(entry), "SQL result withdrawn", 0)),
        );
        receipts
    }

    pub(super) fn retire_sql(&mut self, id: &str, status: &str) {
        if let Some(grant) = self.sql.grants.get_mut(id).filter(|g| open(&g.view.status)) {
            grant.view.status = status.into();
            grant.cancel.send_replace(true);
            for entry in self
                .sql
                .results
                .iter_mut()
                .filter(|entry| Self::should_withdraw(entry, id))
            {
                Self::withdraw(entry);
            }
            self.detach_sql_share(id);
        }
    }

    /// End a grant, cancel its running statement and withdraw undelivered results.
    pub(super) fn end_sql_grant(
        &mut self,
        id: &str,
        status: &str,
        event: &'static str,
    ) -> Result<()> {
        let receipts = self.sql_retirement(id, event);
        if receipts.is_empty() {
            return Ok(());
        }
        let forgotten = self.forget_on_retirement(id, status);
        self.retire_sql(id, status);
        forgotten.and(self.store.scoped_batch(&receipts))
    }

    pub(super) fn close_sql(&mut self, session: &str) {
        self.sql.reviews.retain(|_, r| r.session != session);
        let ids: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|g| g.session == session)
            .map(|g| g.view.id.clone())
            .collect();
        for id in ids {
            self.receipt_warning |= self
                .end_sql_grant(&id, "ended", "SQL query grant session closed")
                .is_err();
        }
        let mut uncertain = Vec::new();
        for e in self.sql.results.iter_mut().filter(|e| e.session == session) {
            if e.view.status == "dispatched" {
                e.view.status = "uncertain".into();
                e.view.payload_json.clear();
                e.view.result = None;
                e.view.plan_json = None;
                uncertain.push(entry_audit(e));
            }
        }
        for a in uncertain {
            self.receipt_warning |= self
                .store
                .scoped(&a, "SQL result delivery unconfirmed", 0)
                .is_err();
        }
    }

    pub(super) fn pause_sql(&mut self, session: &str) {
        for grant in self
            .sql
            .grants
            .values_mut()
            .filter(|grant| grant.session == session)
        {
            let _ = grant.cancel.send(true);
            grant.cancel = watch::channel(false).0;
        }
        for entry in self.sql.results.iter_mut().filter(|entry| {
            entry.session == session
                && matches!(
                    entry.view.status.as_str(),
                    "running" | "pendingReview" | "released" | "failed"
                )
        }) {
            let audit = entry_audit(entry);
            Self::withdraw(entry);
            self.receipt_warning |= self
                .store
                .scoped(&audit, "SQL result withdrawn on assistant pause", 0)
                .is_err();
        }
    }

    pub(super) fn prune_sql(&mut self, clock: &Clock, now: Now) -> Result<()> {
        for (id, (failures, audit)) in self.sql.pending_failures.clone() {
            self.remember_sql_failures(
                &id,
                failures,
                true,
                &[(
                    audit,
                    "SQL query grant suspended after a private store error",
                    0,
                )],
            )?;
            self.sql.pending_failures.remove(&id);
        }
        self.sql
            .reviews
            .retain(|_, r| r.opened.elapsed() < REVIEW_LIFE);
        let expired: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|g| open(&g.view.status) && clock.remaining(&g.deadline.borrow(), now) == 0)
            .map(|g| g.view.id.clone())
            .collect();
        for id in expired {
            self.end_sql_grant(&id, "expired", "SQL query grant expired")?;
        }
        let mut uncertain = Vec::new();
        let mut expired_results = Vec::new();
        for e in &mut self.sql.results {
            if e.view.status == "dispatched" && e.dispatched.is_some_and(|t| t.elapsed() >= HANDOFF)
            {
                e.view.status = "uncertain".into();
                e.view.payload_json.clear();
                e.view.result = None;
                e.view.plan_json = None;
                uncertain.push(entry_audit(e));
            } else if matches!(
                e.view.status.as_str(),
                "pendingReview" | "released" | "failed"
            ) && !e.release_current(clock, now)
            {
                Self::withdraw(e);
                expired_results.push(entry_audit(e));
            }
        }
        for a in uncertain {
            self.store
                .scoped(&a, "SQL result STDIO acknowledgement timed out", 0)?;
        }
        for audit in expired_results {
            self.store.scoped(&audit, "SQL result review expired", 0)?;
        }
        // Keep every undecided result; trim the oldest finished ones.
        let finished = |e: &Entry| {
            !matches!(
                e.view.status.as_str(),
                "running" | "pendingReview" | "released" | "dispatched"
            )
        };
        while self.sql.results.len() > MAX_RESULTS {
            let Some(i) = self.sql.results.iter().position(finished) else {
                break;
            };
            self.sql.results.remove(i);
        }
        // Ended grants are dropped only once none of their results remain listed.
        let results = &self.sql.results;
        let ended: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|g| {
                !open(&g.view.status) && !results.iter().any(|e| e.view.grant_id == g.view.id)
            })
            .map(|g| g.view.id.clone())
            .collect();
        if ended.len() > MAX_RESULTS {
            for id in &ended[..ended.len() - MAX_RESULTS] {
                self.sql.grants.remove(id);
            }
        }
        Ok(())
    }

    fn grant_usable(&self, id: &str, clock: &Clock, now: Now) -> bool {
        self.sql.grants.get(id).is_some_and(|g| {
            open(&g.view.status)
                && self.access_client(&g.session) == Some(g.view.client_id.as_str())
                && !self.client_paused(&g.view.client_id)
                && clock.remaining(&g.deadline.borrow(), now) > 0
                && (g.view.environment != ProfileEnvironment::Production
                    || self
                        .sql
                        .production
                        .contains(&(g.owner, g.view.connection_revision)))
        })
    }

    #[cfg(test)]
    pub(super) fn insert_sql_review(
        &mut self,
        view: McpSqlReview,
        session: String,
        owner: Uuid,
        _authority: String,
        engine: RestrictedEngine,
    ) -> McpSqlReview {
        self.retain_sql_review(Review {
            binding: None,
            database: view.identity.database.clone(),
            view,
            session,
            owner,
            engine,
            opened: Instant::now(),
        })
    }

    pub(super) fn retain_sql_review(&mut self, review: Review) -> McpSqlReview {
        let view = review.view.clone();
        let mut owned: Vec<_> = self
            .sql
            .reviews
            .iter()
            .filter(|(_, previous)| previous.session == review.session)
            .map(|(id, previous)| (previous.opened, id.clone()))
            .collect();
        owned.sort_unstable();
        for (_, id) in owned.into_iter().rev().skip(MAX_REVIEWS - 1) {
            self.sql.reviews.remove(&id);
        }
        self.sql.reviews.insert(view.id.clone(), review);
        view
    }

    pub(super) fn sql_review_binding(&self, client: &str, review: &str) -> Result<Review> {
        let bridge = self.comparison_session(client)?;
        self.sql
            .reviews
            .get(review)
            .filter(|r| {
                r.view.client_id == client
                    && r.session == bridge
                    && r.opened.elapsed() < REVIEW_LIFE
            })
            .cloned()
            .ok_or_else(|| CHANGED.into())
    }

    pub(super) fn sql_summary(&self, client: &str) -> (Vec<McpSqlGrant>, u32) {
        let mut grants: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|grant| grant.view.client_id == client && open(&grant.view.status))
            .map(|grant| grant.view.clone())
            .collect();
        grants.sort_by(|a, b| a.expires_at.cmp(&b.expires_at).then(a.id.cmp(&b.id)));
        let pending = self
            .sql
            .results
            .iter()
            .filter(|entry| entry.client == client && entry.view.status == "pendingReview")
            .count() as u32;
        (grants, pending)
    }

    fn sql_result_binding(
        &self,
        session: Option<&str>,
        id: &str,
    ) -> Result<Option<(String, NativeSqlBinding, RestrictedIdentity)>> {
        if let Some(session) = session {
            self.sql_client(session)?;
        }
        let result = self
            .sql
            .results
            .iter()
            .find(|entry| {
                entry.view.id == id && session.is_none_or(|bridge| entry.session == bridge)
            })
            .ok_or(CHANGED)?;
        let sensitive = if session.is_some() {
            matches!(result.view.status.as_str(), "released" | "failed")
        } else {
            result.view.status == "pendingReview"
        };
        if !sensitive {
            return Ok(None);
        }
        Ok(self
            .sql
            .grants
            .get(&result.view.grant_id)
            .filter(|grant| {
                grant.view.status == "active"
                    || session.is_none() && grant.view.status == "suspended"
            })
            .and_then(|grant| {
                Some((
                    grant.view.id.clone(),
                    grant.binding.clone()?,
                    grant.identity.clone(),
                ))
            }))
    }

    pub(super) fn close_workspace_sql(&mut self, workspace: Uuid) {
        self.sql.reviews.retain(|_, review| {
            review
                .binding
                .as_ref()
                .is_none_or(|binding| binding.scope.workspace != workspace)
        });
        let ids: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|grant| {
                grant
                    .binding
                    .as_ref()
                    .is_some_and(|binding| binding.scope.workspace == workspace)
            })
            .map(|grant| grant.view.id.clone())
            .collect();
        for id in ids {
            self.receipt_warning |= self
                .end_sql_grant(&id, "ended", "SQL grant database session closed")
                .is_err();
        }
    }

    pub(super) fn production_enabled(&self, owner: Uuid, revision: u32) -> bool {
        self.sql.production.contains(&(owner, revision))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn grant_sql(
        &mut self,
        client: &str,
        review: &str,
        minutes: McpGrantDuration,
        caps: RestrictedReadCaps,
        automatic_release: bool,
        acknowledge_write: bool,
        clock: &Clock,
        now: Now,
    ) -> Result<String> {
        let rv = self.sql_review_binding(client, review)?;
        let id = self.issue_sql(
            &rv,
            minutes,
            caps,
            automatic_release,
            acknowledge_write,
            clock,
            now,
        )?;
        self.sql.reviews.remove(review);
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    fn issue_sql(
        &mut self,
        rv: &Review,
        duration: McpGrantDuration,
        caps: RestrictedReadCaps,
        automatic_release: bool,
        acknowledge_write: bool,
        clock: &Clock,
        now: Now,
    ) -> Result<String> {
        check_standalone_duration(duration)?;
        self.check_dormant(
            &rv.view.client_id,
            &rv.view.connection_id,
            &rv.database,
            None,
            None,
        )?;
        self.check_sql_capacity(&rv.session, 1, &HashSet::new())?;
        let deadline = clock.grant_deadline(now, duration);
        let grant = self.prepare_sql(
            rv,
            Limits {
                duration,
                caps,
                automatic_release,
                acknowledge_write,
            },
            &deadline,
            &HashSet::new(),
        )?;
        let (audit, outcome, count) = grant.issuance_receipt();
        self.store.scoped(&audit, outcome, count)?;
        Ok(self.install_sql(grant))
    }

    pub(super) fn check_sql_capacity(
        &self,
        bridge: &str,
        added: usize,
        obsolete: &HashSet<String>,
    ) -> Result<()> {
        let active = self
            .sql
            .grants
            .values()
            .filter(|grant| {
                grant.session == bridge
                    && open(&grant.view.status)
                    && !obsolete.contains(&grant.view.id)
            })
            .count();
        if active + added > MAX_GRANTS {
            return Err("This client can hold up to 256 SQL grants per session.".into());
        }
        Ok(())
    }

    pub(super) fn prepare_sql(
        &self,
        rv: &Review,
        limits: Limits,
        deadline: &Deadline,
        obsolete: &HashSet<String>,
    ) -> Result<Grant> {
        let caps = limits.caps.checked().map_err(|e| e.message)?;
        let client = &rv.view.client_id;
        let session = self.comparison_session(client)?;
        if rv.session != session || rv.opened.elapsed() >= REVIEW_LIFE {
            return Err(CHANGED.into());
        }
        rv.check_acknowledgement(limits.acknowledge_write)?;
        let identity = &rv.view.identity;
        let revision = rv.view.connection_revision;
        if rv.view.environment == ProfileEnvironment::Production
            && !self.sql.production.contains(&(rv.owner, revision))
        {
            return Err("Enable SQL grants for this production connection first.".into());
        }
        if self.sql.grants.values().any(|g| {
            g.session == session
                && open(&g.view.status)
                && g.owner == rv.owner
                && g.view.database == rv.database
                && !obsolete.contains(&g.view.id)
        }) {
            return Err("Revoke the current SQL grant for this database first.".into());
        }
        let label = self
            .comparison_peer(client)
            .map(|(label, _)| label.clone())
            .or_else(|| self.clients.get(client).map(|c| c.view.label.clone()))
            .unwrap_or_default();
        let (cancel, _) = watch::channel(false);
        Ok(Grant {
            view: McpSqlGrant {
                id: new_id(),
                client_id: client.to_owned(),
                client_label: label,
                connection_id: rv.view.connection_id.clone(),
                connection_revision: revision,
                connection_name: rv.view.connection_name.clone(),
                engine: rv.engine,
                environment: rv.view.environment,
                database: rv.database.clone(),
                login: identity.login.clone(),
                role: identity.role.clone(),
                caps,
                automatic_release: limits.automatic_release,
                duration: limits.duration,
                expires_at: deadline.grant_expiry()?,
                status: "active".into(),
                warnings: rv.view.warnings.clone(),
                failures: 0,
                failure_budget: FAILURE_BUDGET,
            },
            session,
            binding: rv.binding.clone(),
            identity: identity.clone(),
            owner: rv.owner,
            deadline: watch::channel(deadline.clone()).0,
            cancel,
        })
    }

    pub(super) fn install_sql(&mut self, grant: Grant) -> String {
        let id = grant.view.id.clone();
        self.sql.grants.insert(id.clone(), grant);
        id
    }

    fn standalone_sql(&self, client: &str, id: &str) -> Result<&Grant> {
        let bridge = self.comparison_session(client)?;
        let grant = self
            .sql
            .grants
            .get(id)
            .filter(|grant| {
                grant.session == bridge
                    && grant.view.client_id == client
                    && open(&grant.view.status)
            })
            .ok_or(CHANGED)?;
        if self.sql_share(&bridge, id).is_some() {
            return Err("Edit the owning database access or policy for this SQL grant.".into());
        }
        Ok(grant)
    }

    fn update_sql_duration(
        &mut self,
        client: &str,
        id: &str,
        minutes: McpGrantDuration,
        clock: &Clock,
        now: Now,
    ) -> Result<()> {
        check_standalone_duration(minutes)?;
        let grant = self.standalone_sql(client, id)?;
        if clock.remaining(&grant.deadline.borrow(), now) == 0 {
            return Err(CHANGED.into());
        }
        let deadline = clock.grant_deadline(now, minutes);
        let expires_at = deadline.grant_expiry()?;
        let event = audit(client, grant, None, "execute_read_query");
        self.store.scoped(&event, "SQL grant duration changed", 0)?;
        self.change_linked_sql_duration(id, minutes, &deadline, expires_at);
        Ok(())
    }

    pub(super) fn linked_sql_identity(
        &self,
        bridge: &str,
        id: &str,
    ) -> Result<&RestrictedIdentity> {
        self.sql
            .grants
            .get(id)
            .filter(|grant| grant.session == bridge && open(&grant.view.status))
            .map(|grant| &grant.identity)
            .ok_or_else(|| CHANGED.into())
    }

    pub(super) fn change_linked_sql_duration(
        &mut self,
        id: &str,
        minutes: McpGrantDuration,
        deadline: &Deadline,
        expires_at: Option<String>,
    ) {
        if let Some(grant) = self.sql.grants.get_mut(id) {
            grant.change_duration(minutes, deadline, expires_at);
        }
    }

    pub(super) fn set_sql_production(
        &mut self,
        owner: Uuid,
        revision: u32,
        enabled: bool,
    ) -> Result<()> {
        let id = owner.to_string();
        if enabled {
            self.store
                .event(&id, "SQL grants enabled for a production connection", 0)?;
            self.sql.production.insert((owner, revision));
            return Ok(());
        }
        self.sql.production.remove(&(owner, revision));
        self.disable_production_set_sql(owner, revision);
        let forgetting = self.forget_production_sql(owner, revision);
        let mut receipt = forgetting.and(self.store.event(
            &id,
            "SQL grants disabled for a production connection",
            0,
        ));
        let affected: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|g| {
                g.owner == owner
                    && g.view.connection_revision == revision
                    && g.view.environment == ProfileEnvironment::Production
                    && open(&g.view.status)
            })
            .map(|g| g.view.id.clone())
            .collect();
        for grant in affected {
            let closed = self.end_sql_grant(
                &grant,
                "revoked",
                "SQL query grant revoked with production access",
            );
            receipt = receipt.and(closed);
        }
        receipt
    }

    fn count_failure(&mut self, grant: &str) -> Result<()> {
        let Some(g) = self.sql.grants.get(grant).filter(|g| open(&g.view.status)) else {
            return Ok(());
        };
        let failures = g.view.failures.saturating_add(1);
        let newly_suspended = failures >= g.view.failure_budget && g.view.status == "active";
        let suspended = newly_suspended || g.view.status == "suspended";
        let audit = audit(&g.view.client_id, g, None, "execute_read_query");
        let events = newly_suspended.then(|| {
            (
                audit.clone(),
                "SQL query grant suspended after repeated failures",
                0,
            )
        });
        let recorded = self.remember_sql_failures(grant, failures, suspended, events.as_slice());
        if recorded.is_err() {
            self.sql
                .pending_failures
                .insert(grant.into(), (failures, audit));
        }
        let g = self.sql.grants.get_mut(grant).ok_or(CHANGED)?;
        g.view.failures = failures;
        if suspended || recorded.is_err() {
            g.view.status = "suspended".into();
        }
        recorded
    }

    /// The operator lets a suspended grant continue with a fresh failure budget.
    pub(super) fn resume_sql(&mut self, id: &str, clock: &Clock, now: Now) -> Result<()> {
        if self.sql.pending_failures.contains_key(id) || !self.grant_usable(id, clock, now) {
            return Err(CHANGED.into());
        }
        let g = self
            .sql
            .grants
            .get(id)
            .filter(|g| g.view.status == "suspended")
            .ok_or(CHANGED)?;
        let audit = audit(&g.view.client_id, g, None, "execute_read_query");
        self.remember_sql_failures(
            id,
            0,
            false,
            &[(audit, "SQL query grant resumed by the operator", 0)],
        )?;
        let grant = self.sql.grants.get_mut(id).ok_or(CHANGED)?;
        grant.view.status = "active".into();
        grant.view.failures = 0;
        Ok(())
    }

    pub(super) fn release_sql(&mut self, id: &str, clock: &Clock, now: Now) -> Result<()> {
        let entry = self
            .sql
            .results
            .iter()
            .find(|e| {
                e.view.id == id && e.view.status == "pendingReview" && e.release_current(clock, now)
            })
            .ok_or(CHANGED)?;
        let grant = &entry.view.grant_id;
        if !self.grant_usable(grant, clock, now) {
            return Err(CHANGED.into());
        }
        let (status, event, rows) = if entry.view.error.is_some() {
            ("failed", "SQL failure codes released by the operator", 0)
        } else {
            (
                "released",
                "SQL result released by the operator",
                entry.view.row_count as usize,
            )
        };
        self.store.scoped(&entry_audit(entry), event, rows)?;
        let fresh = clock.now()?;
        if !self.grant_usable(grant, clock, fresh) || !entry.release_current(clock, fresh) {
            return Err(CHANGED.into());
        }
        let entry = self
            .sql
            .results
            .iter_mut()
            .find(|e| e.view.id == id)
            .ok_or(CHANGED)?;
        entry.view.status = status.into();
        Ok(())
    }

    pub(super) fn decline_sql(&mut self, id: &str) -> Result<()> {
        let entry = self
            .sql
            .results
            .iter_mut()
            .find(|e| {
                e.view.id == id && matches!(e.view.status.as_str(), "pendingReview" | "released")
            })
            .ok_or(CHANGED)?;
        Self::withdraw(entry);
        entry.view.status = "declined".into();
        let audit = entry_audit(entry);
        self.store
            .scoped(&audit, "SQL result declined by the operator", 0)
    }

    pub(super) fn sql_views(
        &self,
        clock: &Clock,
        now: Now,
    ) -> (Vec<McpSqlGrant>, Vec<McpSqlResult>) {
        let mut grants: Vec<_> = self
            .sql
            .grants
            .values()
            .map(|g| {
                let mut v = g.view.clone();
                if open(&v.status) && clock.remaining(&g.deadline.borrow(), now) == 0 {
                    v.status = "expired".into();
                }
                v
            })
            .collect();
        grants.sort_by(|a, b| a.expires_at.cmp(&b.expires_at).then(a.id.cmp(&b.id)));
        let results = self
            .sql
            .results
            .iter()
            .rev()
            .map(|e| e.view.clone())
            .collect();
        (grants, results)
    }
}

fn check_standalone_duration(duration: McpGrantDuration) -> Result<()> {
    if !duration.valid() || duration.persistent() {
        return Err("Choose a timed or session duration for this SQL grant.".into());
    }
    Ok(())
}
