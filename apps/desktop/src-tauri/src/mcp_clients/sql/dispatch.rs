//! Bridge requests under an SQL query grant.
use super::*;
use datastratum_application::restricted_read::{
    AuditUnavailable, RestrictedReadAudit, RestrictedReadAuditSink, RestrictedReadRequest,
    RestrictedTarget, run,
};
use datastratum_core::RestrictedReadErrorKind;
use datastratum_mcp_bridge::SqlTool;
use tauri::{AppHandle, Manager, Runtime};
use tokio::time::timeout;

const CONNECT_LIMIT: Duration = Duration::from_secs(12);

pub(in crate::mcp_clients) async fn invoke<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    request: SqlTool,
) -> Result<String> {
    let clients = app.state::<McpClients>();
    match request {
        SqlTool::Discover => clients.access(|r, now| r.discover_sql(session, &clients.clock, now)),
        SqlTool::Result { result } => {
            clients.access(|r, now| r.fetch_sql(session, &result, &clients.clock, now))
        }
        SqlTool::Execute { grant, sql } => {
            execute(app, session, &grant, sql, RestrictedOperation::Execute).await
        }
        SqlTool::Explain { grant, sql } => {
            execute(app, session, &grant, sql, RestrictedOperation::Explain).await
        }
    }
}

pub(in crate::mcp_clients) fn flushed(
    clients: &McpClients,
    session: &str,
    result: &str,
) -> Result<()> {
    clients.access(|r, _| r.sql_flushed(session, result))
}

/// Exactly one private journal row per call, written before any release.
struct Journal<'a> {
    clients: &'a McpClients,
    grant: &'a str,
    result: &'a str,
}
impl RestrictedReadAuditSink for Journal<'_> {
    fn record(&self, event: &RestrictedReadAudit) -> std::result::Result<(), AuditUnavailable> {
        self.clients
            .access(|r, _| r.store.sql_event(self.grant, self.result, event))
            .map_err(|_| AuditUnavailable)
    }
}

async fn execute<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    grant: &str,
    sql: String,
    operation: RestrictedOperation,
) -> Result<String> {
    let clients = app.state::<McpClients>();
    let a = clients
        .access(|r, now| r.admit_sql(session, grant, operation, &sql, &clients.clock, now))?;
    let request = RestrictedReadRequest {
        client: a.client.clone(),
        connection_id: a.owner.to_string(),
        connection_revision: a.grant.connection_revision,
        operation,
        sql,
        caps: a.grant.caps,
    };
    let journal = Journal {
        clients: clients.inner(),
        grant: &a.grant.id,
        result: &a.result,
    };
    let mut cancel = a.cancel.clone();
    // Revocation, expiry or a closed session cancels the running statement.
    let cancelled = async move {
        let _ = cancel.wait_for(|ended| *ended).await;
    };
    let connected = timeout(
        CONNECT_LIMIT,
        connect(app, a.owner, a.grant.connection_revision, &a.authority),
    )
    .await
    .unwrap_or_else(|_| {
        Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unavailable,
            "The dedicated connection did not open in time.",
        )
        .infrastructure())
    });
    let outcome = match connected {
        Ok(target) => run(target, &request, cancelled, &journal).await.result,
        Err(error) => {
            if error.kind == RestrictedReadErrorKind::SessionChanged {
                let _ = clients.access(|r, _| {
                    r.end_sql_grant(&a.grant.id, "stale", "SQL grant connection changed")
                });
            }
            let event = RestrictedReadAudit {
                client: request.client.clone(),
                connection_id: request.connection_id.clone(),
                connection_revision: request.connection_revision,
                operation,
                statement_digest: a.digest.clone(),
                row_count: 0,
                truncated: None,
                outcome: error.kind.code(),
                sqlstate: error.sqlstate.clone(),
                native_code: error.native_code,
            };
            journal.record(&event).map_err(|_| store::PRIVATE)?;
            Err(error)
        }
    };
    clients.access(|r, now| r.finish_sql(session, &a, outcome, &clients.clock, now))
}

pub(super) const CLOSED: &str =
    "Open this saved connection in the desktop to review or run SQL for this grant.";

/// Whether an open desktop workspace holds this saved connection at this revision.
pub(super) async fn connection_open<R: Runtime>(
    app: &AppHandle<R>,
    owner: Uuid,
    revision: u32,
) -> bool {
    match app.try_state::<crate::workspaces::Workspaces>() {
        Some(registry) => registry.holding_profile(owner, revision).await.is_some(),
        None => false,
    }
}

/// Open a fresh, dedicated connection from the exact reviewed saved profile.
pub(super) async fn connect<R: Runtime>(
    app: &AppHandle<R>,
    owner: Uuid,
    revision: u32,
    authority: &str,
) -> std::result::Result<RestrictedTarget, RestrictedReadError> {
    // Nothing here depends on the client's statement, so none of these failures
    // spends the grant's failure budget.
    let changed = || {
        RestrictedReadError::new(RestrictedReadErrorKind::SessionChanged, CHANGED).infrastructure()
    };
    let unavailable =
        |message: String, sqlstate: Option<String>, code: Option<i32>| RestrictedReadError {
            kind: RestrictedReadErrorKind::Unavailable,
            sqlstate,
            native_code: code,
            message,
            infrastructure: true,
        };
    // A profile-level grant targets the configured default database and cannot borrow
    // authority from one of the database targets opened underneath it.
    let registry = app
        .try_state::<crate::workspaces::Workspaces>()
        .ok_or_else(|| unavailable(CLOSED.into(), None, None))?;
    let workspace = registry
        .holding_profile(owner, revision)
        .await
        .ok_or_else(|| unavailable(CLOSED.into(), None, None))?;
    let binding = workspace.workbench.held();
    let p = app.state::<Profiles>();
    p.check_migration_profile((owner, revision), authority)
        .map_err(|_| changed())?;
    let material = p
        .run(move |r| r.saved_material((owner, revision)))
        .await
        .map_err(|e| unavailable(e, None, None))?;
    if binding.database.as_deref() != Some(material.fields.initial_database()) {
        return Err(changed());
    }
    let target = match material.fields.engine() {
        ProfileEngine::Postgresql => {
            #[cfg(test)]
            let ca = p.fixture_ca().map(<[u8]>::to_vec);
            #[cfg(not(test))]
            let ca: Option<Vec<u8>> = None;
            let live = material
                .connect(ca.as_deref())
                .await
                .map_err(|c| unavailable(c.message, c.sqlstate, c.server_code))?;
            Ok(RestrictedTarget::Postgresql(live.session))
        }
        ProfileEngine::Mysql | ProfileEngine::Mariadb => {
            let conn = material
                .connect_mysql_restricted()
                .await
                .map_err(|c| unavailable(c.message, c.sqlstate, c.server_code))?;
            Ok(RestrictedTarget::Mysql(conn))
        }
        ProfileEngine::Mongodb
        | ProfileEngine::Redis
        | ProfileEngine::Valkey
        | ProfileEngine::Sqlserver => Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unsupported,
            "This engine accepts structured reads only.",
        )
        .infrastructure()),
    }?;
    let current = registry.holding_profile(owner, revision).await;
    if !current.is_some_and(|current| {
        current.key() == workspace.key() && current.workbench.held() == binding
    }) {
        target.close();
        return Err(unavailable(CLOSED.into(), None, None));
    }
    Ok(target)
}
