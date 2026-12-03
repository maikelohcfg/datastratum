//! SQL query grants: an external MCP client submits its own statements to the
//! natively enforced restricted read service for one saved connection.
//!
//! Authority model:
//! - A grant binds one paired client, its single live bridge session, and one
//!   saved connection by id, revision and profile authority hash. Each call
//!   opens a fresh dedicated connection from that saved profile; no editor or
//!   workbench session is used.
//! - The operator first inspects the login natively. Superusers (or logins
//!   that can become one) cannot be granted. A role that holds write
//!   privileges needs an explicit acknowledgement.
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
pub(super) use dispatch::{flushed, invoke};

use super::*;
use datastratum_application::restricted_read::{
    RestrictedOperation, RestrictedOutput, statement_digest,
};
use datastratum_core::{
    McpSqlGrant, McpSqlResult, McpSqlReview, ProfileEngine, ProfileEnvironment, RestrictedEngine,
    RestrictedReadCaps, RestrictedReadError,
};
use serde_json::json;
use std::collections::HashSet;
use tokio::sync::watch;

pub(super) const CHANGED: &str =
    "The SQL grant, its connection or the reviewed login changed. Inspect the connection again.";
const MAX_GRANTS: usize = 8;
const MAX_PENDING: usize = 4;
/// Failed statements a review-mode grant may accumulate before it suspends.
/// Error codes are data; this bounds how much a client can probe through them.
/// Only failures the client's statement can cause count; see [`client_caused`].
pub(super) const FAILURE_BUDGET: u32 = 8;
/// A failed statement under per-result review returns only this code until the
/// operator releases the native codes.
const HELD_FOR_REVIEW: &str = "held_for_review";
const SUSPENDED: &str =
    "This SQL grant is suspended after repeated failures. The operator can resume it.";
const MAX_RESULTS: usize = 32;
const REVIEW_LIFE: Duration = Duration::from_secs(300);
const HANDOFF: Duration = Duration::from_secs(20);
/// Below the bridge's 512 KiB session frame, with room for the reply envelope.
const MAX_PAYLOAD: usize = 500 * 1024;

pub(super) struct Review {
    view: McpSqlReview,
    session: String,
    owner: Uuid,
    authority: String,
    engine: RestrictedEngine,
    database: String,
    opened: Instant,
}

pub(super) struct Grant {
    pub(super) view: McpSqlGrant,
    session: String,
    owner: Uuid,
    authority: String,
    deadline: Deadline,
    cancel: watch::Sender<bool>,
}

pub(super) struct Entry {
    pub(super) view: McpSqlResult,
    session: String,
    client: String,
    owner: Uuid,
    revision: u32,
    dispatched: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Sql {
    reviews: HashMap<String, Review>,
    pub(super) grants: HashMap<String, Grant>,
    pub(super) results: Vec<Entry>,
    production: HashSet<(Uuid, u32)>,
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
        ProfileEngine::Mongodb | ProfileEngine::Redis | ProfileEngine::Valkey => None,
    }
}

pub(super) fn engine_name(engine: ProfileEngine) -> &'static str {
    match engine {
        ProfileEngine::Postgresql => "postgresql",
        ProfileEngine::Mysql => "mysql",
        ProfileEngine::Mariadb => "mariadb",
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

/// Whether a failure spends the client's budget: a refusal, or an error its
/// statement or request caused. Infrastructure failures do not: a connection
/// that could not open or was lost, a closed desktop connection, connection
/// limits, a server shutting down or ending idle sessions, cancellation by the
/// operator, and a login that became ineligible. A statement timeout counts,
/// because the client's SQL decides how long it runs and an uncounted timeout
/// would be an unbounded pass/fail probe. Lock and serialization failures
/// count too, since the client's own concurrent calls can provoke them.
pub(super) fn client_caused(e: &RestrictedReadError) -> bool {
    use datastratum_core::RestrictedReadErrorKind as Kind;
    match e.kind {
        Kind::Unavailable | Kind::Cancelled | Kind::Ineligible => false,
        Kind::Refused => !infrastructure(e.sqlstate.as_deref(), e.native_code),
        _ => true,
    }
}

/// Native codes of failures the submitted statement cannot cause.
fn infrastructure(sqlstate: Option<&str>, native_code: Option<i32>) -> bool {
    // PostgreSQL: connection exceptions (class 08), too_many_connections,
    // admin_shutdown, crash_shutdown, cannot_connect_now, idle_session_timeout
    // and idle_in_transaction_session_timeout. MySQL/MariaDB report connection
    // failures in class 08 as well (1040 too many connections, 1053 shutdown).
    sqlstate.is_some_and(|s| {
        s.starts_with("08") || matches!(s, "53300" | "57P01" | "57P02" | "57P03" | "57P05" | "25P03")
    })
    // MySQL/MariaDB: max_user_connections (1203), connection killed (1927),
    // MariaDB's client interaction timeout (4031).
    || matches!(native_code, Some(1040 | 1053 | 1203 | 1927 | 4031))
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
    pub authority: String,
    pub result: String,
    pub digest: String,
    pub cancel: watch::Receiver<bool>,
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
                    && clock.remaining(&g.deadline, now) > 0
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
        let pending = self
            .sql
            .results
            .iter()
            .filter(|e| {
                e.view.grant_id == grant
                    && matches!(
                        e.view.status.as_str(),
                        "running" | "pendingReview" | "released"
                    )
            })
            .count();
        if pending >= MAX_PENDING {
            return Err("Review or decline the pending SQL results first.".into());
        }
        let result = new_id();
        let digest = statement_digest(sql);
        let admitted = Admitted {
            client: g.view.client_id.clone(),
            grant: g.view.clone(),
            owner: g.owner,
            authority: g.authority.clone(),
            result: result.clone(),
            digest: digest.clone(),
            cancel: g.cancel.subscribe(),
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
            dispatched: None,
        };
        self.store
            .scoped(&entry_audit(&entry), "SQL request admitted", 0)?;
        self.sql.results.push(entry);
        Ok(admitted)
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
        let active = self.live_grant(session, &a.grant.id, clock, now).is_ok();
        let entry = find(&mut self.sql.results, session, &a.result)?;
        if entry.view.status != "running" {
            return Err(CHANGED.into());
        }
        if !active {
            entry.view.status = "withdrawn".into();
            let audit = entry_audit(entry);
            self.store
                .scoped(&audit, "SQL result withdrawn before release", 0)?;
            return Err(CHANGED.into());
        }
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
                    entry.view.status = "failed".into();
                    self.store.scoped(&audit, "SQL failure codes returned", 0)?;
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
            entry.view.status = "dispatched".into();
            entry.dispatched = Some(Instant::now());
            let audit = entry_audit(entry);
            self.store.scoped(
                &audit,
                "SQL result released automatically within caps",
                rows,
            )?;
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
        match entry.view.status.as_str() {
            "released" | "pendingReview" | "running" if suspended => {
                Ok(status_payload(id, "pending_review"))
            }
            "released" if active => {
                entry.view.status = "dispatched".into();
                entry.dispatched = Some(Instant::now());
                let payload = entry.view.payload_json.clone();
                let rows = entry.view.row_count as usize;
                let audit = entry_audit(entry);
                self.store
                    .scoped(&audit, "SQL reviewed result dispatched", rows)?;
                Ok(payload)
            }
            "released" | "pendingReview" | "running" if !active => {
                Self::withdraw(entry);
                let audit = entry_audit(entry);
                self.store.scoped(&audit, "SQL result withdrawn", 0)?;
                Ok(status_payload(id, "withdrawn"))
            }
            "pendingReview" | "running" => Ok(status_payload(id, "pending_review")),
            "failed" => Ok(entry.view.payload_json.clone()),
            "declined" | "withdrawn" => Ok(status_payload(id, &entry.view.status)),
            _ => Ok(status_payload(id, "delivered")),
        }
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
                json!({
                    "grant": g.view.id,
                    "engine": g.view.engine,
                    "database": g.view.database,
                    "role": g.view.role,
                    "environment": g.view.environment,
                    "limits": g.view.caps,
                    "automaticRelease": g.view.automatic_release,
                    "expiresAt": g.view.expires_at,
                    "operations": ["execute_read_query", "explain_query", "get_query_result"],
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
    }

    /// End a grant, cancel its running statement and withdraw undelivered results.
    pub(super) fn end_sql_grant(
        &mut self,
        id: &str,
        status: &str,
        event: &'static str,
    ) -> Result<()> {
        let Some(g) = self.sql.grants.get_mut(id) else {
            return Ok(());
        };
        if !open(&g.view.status) {
            return Ok(());
        }
        g.view.status = status.into();
        let _ = g.cancel.send(true);
        let audit = audit(&g.view.client_id, g, None, "execute_read_query");
        let mut withdrawn = Vec::new();
        for e in self
            .sql
            .results
            .iter_mut()
            .filter(|e| e.view.grant_id == id)
        {
            if matches!(
                e.view.status.as_str(),
                "running" | "pendingReview" | "released"
            ) {
                Self::withdraw(e);
                withdrawn.push(entry_audit(e));
            }
        }
        self.store.scoped(&audit, event, 0)?;
        for a in withdrawn {
            self.receipt_warning |= self.store.scoped(&a, "SQL result withdrawn", 0).is_err();
        }
        Ok(())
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

    pub(super) fn prune_sql(&mut self, clock: &Clock, now: Now) -> Result<()> {
        self.sql
            .reviews
            .retain(|_, r| r.opened.elapsed() < REVIEW_LIFE);
        let expired: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|g| open(&g.view.status) && clock.remaining(&g.deadline, now) == 0)
            .map(|g| g.view.id.clone())
            .collect();
        for id in expired {
            self.end_sql_grant(&id, "expired", "SQL query grant expired")?;
        }
        let mut uncertain = Vec::new();
        for e in &mut self.sql.results {
            if e.view.status == "dispatched" && e.dispatched.is_some_and(|t| t.elapsed() >= HANDOFF)
            {
                e.view.status = "uncertain".into();
                e.view.payload_json.clear();
                e.view.result = None;
                e.view.plan_json = None;
                uncertain.push(entry_audit(e));
            }
        }
        for a in uncertain {
            self.store
                .scoped(&a, "SQL result STDIO acknowledgement timed out", 0)?;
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
                && clock.remaining(&g.deadline, now) > 0
                && (g.view.environment != ProfileEnvironment::Production
                    || self
                        .sql
                        .production
                        .contains(&(g.owner, g.view.connection_revision)))
        })
    }

    pub(super) fn insert_sql_review(
        &mut self,
        view: McpSqlReview,
        session: String,
        owner: Uuid,
        authority: String,
        engine: RestrictedEngine,
    ) -> McpSqlReview {
        let database = view.identity.database.clone();
        self.sql.reviews.insert(
            view.id.clone(),
            Review {
                view: view.clone(),
                session,
                owner,
                authority,
                engine,
                database,
                opened: Instant::now(),
            },
        );
        view
    }

    pub(super) fn sql_review_binding(
        &self,
        client: &str,
        review: &str,
    ) -> Result<(Uuid, u32, String)> {
        let r = self
            .sql
            .reviews
            .get(review)
            .filter(|r| r.view.client_id == client && r.opened.elapsed() < REVIEW_LIFE)
            .ok_or(CHANGED)?;
        Ok((r.owner, r.view.connection_revision, r.authority.clone()))
    }

    pub(super) fn production_enabled(&self, owner: Uuid, revision: u32) -> bool {
        self.sql.production.contains(&(owner, revision))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn grant_sql(
        &mut self,
        client: &str,
        review: &str,
        minutes: u64,
        caps: RestrictedReadCaps,
        automatic_release: bool,
        acknowledge_write: bool,
        clock: &Clock,
        now: Now,
    ) -> Result<String> {
        if !matches!(minutes, 15 | 60) {
            return Err("Choose a 15 or 60 minute SQL grant.".into());
        }
        let caps = caps.checked().map_err(|e| e.message)?;
        let session = self.comparison_session(client)?;
        let rv = self
            .sql
            .reviews
            .get(review)
            .filter(|r| {
                r.view.client_id == client
                    && r.session == session
                    && r.opened.elapsed() < REVIEW_LIFE
            })
            .ok_or(CHANGED)?;
        let identity = &rv.view.identity;
        if identity.superuser {
            return Err("This login is a superuser or can become one. Use a least-privilege login for SQL grants.".into());
        }
        let revision = rv.view.connection_revision;
        if rv.view.environment == ProfileEnvironment::Production
            && !self.sql.production.contains(&(rv.owner, revision))
        {
            return Err("Enable SQL grants for this production connection first.".into());
        }
        if identity.can_write && !acknowledge_write {
            return Err(
                "This role holds write privileges. Acknowledge them or use a read-only login."
                    .into(),
            );
        }
        let active: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|g| g.session == session && open(&g.view.status))
            .collect();
        if active.iter().any(|g| g.owner == rv.owner) {
            return Err("Revoke the current SQL grant for this connection first.".into());
        }
        if active.len() >= MAX_GRANTS {
            return Err("This client already holds eight SQL grants.".into());
        }
        let label = self
            .comparison_peer(client)
            .map(|(label, _)| label.clone())
            .or_else(|| self.clients.get(client).map(|c| c.view.label.clone()))
            .unwrap_or_default();
        let deadline = clock.deadline(now, Duration::from_secs(minutes * 60));
        let (cancel, _) = watch::channel(false);
        let grant = Grant {
            view: McpSqlGrant {
                id: new_id(),
                client_id: client.into(),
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
                automatic_release,
                expires_at: deadline.expires()?,
                status: "active".into(),
                warnings: rv.view.warnings.clone(),
                failures: 0,
                failure_budget: FAILURE_BUDGET,
            },
            session,
            owner: rv.owner,
            authority: rv.authority.clone(),
            deadline,
            cancel,
        };
        self.store.scoped(
            &audit(client, &grant, None, "execute_read_query"),
            if automatic_release {
                "SQL query grant issued with automatic release within caps"
            } else {
                "SQL query grant issued with per-result review"
            },
            0,
        )?;
        self.sql.reviews.remove(review);
        let id = grant.view.id.clone();
        self.sql.grants.insert(id.clone(), grant);
        Ok(id)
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
        self.store
            .event(&id, "SQL grants disabled for a production connection", 0)?;
        let affected: Vec<_> = self
            .sql
            .grants
            .values()
            .filter(|g| g.owner == owner && open(&g.view.status))
            .map(|g| g.view.id.clone())
            .collect();
        for grant in affected {
            self.end_sql_grant(
                &grant,
                "revoked",
                "SQL query grant revoked with production access",
            )?;
        }
        Ok(())
    }

    fn count_failure(&mut self, grant: &str) -> Result<()> {
        let Some(g) = self.sql.grants.get_mut(grant) else {
            return Ok(());
        };
        g.view.failures += 1;
        if g.view.failures >= g.view.failure_budget && g.view.status == "active" {
            g.view.status = "suspended".into();
            let audit = audit(&g.view.client_id, g, None, "execute_read_query");
            self.store.scoped(
                &audit,
                "SQL query grant suspended after repeated failures",
                0,
            )?;
        }
        Ok(())
    }

    /// The operator lets a suspended grant continue with a fresh failure budget.
    pub(super) fn resume_sql(&mut self, id: &str, clock: &Clock, now: Now) -> Result<()> {
        let g = self
            .sql
            .grants
            .get_mut(id)
            .filter(|g| g.view.status == "suspended" && clock.remaining(&g.deadline, now) > 0)
            .ok_or(CHANGED)?;
        g.view.status = "active".into();
        g.view.failures = 0;
        let audit = audit(&g.view.client_id, g, None, "execute_read_query");
        self.store
            .scoped(&audit, "SQL query grant resumed by the operator", 0)
    }

    pub(super) fn release_sql(&mut self, id: &str, clock: &Clock, now: Now) -> Result<()> {
        let grant = self
            .sql
            .results
            .iter()
            .find(|e| e.view.id == id && e.view.status == "pendingReview")
            .ok_or(CHANGED)?
            .view
            .grant_id
            .clone();
        if !self.grant_usable(&grant, clock, now) {
            return Err(CHANGED.into());
        }
        let entry = self
            .sql
            .results
            .iter_mut()
            .find(|e| e.view.id == id)
            .ok_or(CHANGED)?;
        let audit = entry_audit(entry);
        if entry.view.error.is_some() {
            // The client's next fetch returns the native codes.
            entry.view.status = "failed".into();
            return self
                .store
                .scoped(&audit, "SQL failure codes released by the operator", 0);
        }
        entry.view.status = "released".into();
        let rows = entry.view.row_count as usize;
        self.store
            .scoped(&audit, "SQL result released by the operator", rows)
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
                if open(&v.status) && clock.remaining(&g.deadline, now) == 0 {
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
