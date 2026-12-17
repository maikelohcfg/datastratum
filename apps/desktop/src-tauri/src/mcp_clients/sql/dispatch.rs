//! Bridge requests under an SQL query grant.
use super::*;
use crate::mcp_clients::requests::preflight::Admission;
use datastratum_application::restricted_read::{
    AuditUnavailable, RestrictedReadAudit, RestrictedReadAuditSink, RestrictedReadRequest,
    RestrictedTarget, run_guided,
};
use datastratum_core::RestrictedReadErrorKind;
use datastratum_mcp_bridge::SqlTool;
use datastratum_postgres::administration;
use tauri::{AppHandle, Manager, Runtime};
use tokio::time::timeout;

const INSPECT_LIMIT: Duration = Duration::from_secs(20);

pub(in crate::mcp_clients) async fn invoke<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    request: SqlTool,
) -> Result<String> {
    let clients = app.state::<McpClients>();
    match request {
        SqlTool::Discover | SqlTool::DiscoverPage { .. } => {
            let (after, limit) = match &request {
                SqlTool::DiscoverPage { after, limit } => (after.as_deref(), *limit),
                _ => (None, None),
            };
            clients.access(|r, now| {
                r.activity_epoch(session)?;
                let raw = r.discover_sql(session, &clients.clock, now)?;
                crate::mcp_clients::access::dispatch::pages::sql(&raw, after, limit)
            })
        }
        SqlTool::Result { result } => {
            let epoch = clients.access(|r, _| r.activity_epoch(session))?;
            let scope = recheck_result(app, Some(session), &result).await?;
            if let Some(scope) = scope {
                scope
                    .with_authority(&app.state::<crate::workspaces::Workspaces>(), || {
                        clients.access(|r, now| {
                            r.check_activity(session, epoch)?;
                            r.fetch_sql(session, &result, true, &clients.clock, now)
                        })
                    })
                    .await
            } else {
                clients.access(|r, now| {
                    r.check_activity(session, epoch)?;
                    r.fetch_sql(session, &result, false, &clients.clock, now)
                })
            }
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
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other restricted reads are in progress.")?;
    let tool = match operation {
        RestrictedOperation::Execute => "execute_read_query",
        RestrictedOperation::Explain => "explain_query",
    };
    let admitted = clients.access(|r, now| {
        let epoch = r.activity_epoch(session)?;
        r.live_grant(session, grant, &clients.clock, now)?;
        r.check_sql_result_capacity(grant)?;
        if let Some(share) = r.sql_share(session, grant) {
            match r.preflight(
                session,
                tool,
                &[share],
                &sql,
                Some(&sql),
                true,
                &clients.clock,
                now,
            )? {
                Admission::Hold(response) => return Ok(Err(response)),
                Admission::Proceed(_) => (),
            }
        }
        Ok(Ok((
            r.admit_sql(session, grant, operation, &sql, &clients.clock, now)?,
            epoch,
        )))
    })?;
    let (a, epoch) = match admitted {
        Ok(admitted) => admitted,
        Err(response) => return Ok(response),
    };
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
    let cancelled = cancellation(&a, &clients.clock);
    let bound = a.binding.as_ref().ok_or(CHANGED)?;
    let connected = timeout(INSPECT_LIMIT, verified_target(app, bound, &a.identity))
        .await
        .unwrap_or_else(|_| Err(inspect_timeout()))
        .and_then(|target| {
            let active = clients.access(|r, now| {
                r.check_activity(session, epoch)?;
                r.live_grant(session, grant, &clients.clock, now)?;
                if operation == RestrictedOperation::Execute {
                    r.count_query(&a.client);
                }
                Ok(())
            });
            if active.is_err() {
                target.close();
                return Err(
                    RestrictedReadError::new(RestrictedReadErrorKind::Cancelled, CHANGED)
                        .infrastructure(),
                );
            }
            Ok(target)
        });
    let outcome = match connected {
        Ok(target) => {
            // The review displays SQLite's logical database as main. The
            // driver verifies the basename of the same pinned file handle.
            let mut expected = a.identity.clone();
            if expected.engine == RestrictedEngine::Sqlite {
                expected.database.clone_from(&bound.scope.name);
            }
            run_guided(target, &request, cancelled, &journal, &expected)
                .await
                .result
        }
        Err(error) => {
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
    if outcome.as_ref().is_err_and(|error| {
        error.kind == RestrictedReadErrorKind::SessionChanged && error.infrastructure
    }) {
        clients
            .access(|r, _| r.end_sql_grant(&a.grant.id, "stale", "SQL grant connection changed"))?;
        return Err(CHANGED.into());
    }
    let workspaces = app.state::<crate::workspaces::Workspaces>();
    let origin = timeout(INSPECT_LIMIT, confirm_origin(&workspaces, bound)).await;
    if !matches!(origin, Ok(Ok(()))) {
        clients
            .access(|r, _| r.end_sql_grant(&a.grant.id, "stale", "SQL grant connection changed"))?;
        return Err(CHANGED.into());
    }
    bound
        .scope
        .with_authority(&workspaces, || {
            clients.access(|r, now| {
                r.check_activity(session, epoch)?;
                r.finish_sql(session, &a, outcome, &clients.clock, now)
            })
        })
        .await
}

async fn cancellation(admitted: &Admitted, clock: &Clock) {
    let mut cancelled = admitted.cancel.clone();
    let mut deadline = admitted.deadline.clone();
    loop {
        let Ok(now) = clock.now() else { return };
        let remaining = clock.remaining(&deadline.borrow_and_update(), now);
        if remaining == 0 {
            return;
        }
        // Re-evaluate shortening and extension without cancelling the query.
        // The driver still enforces its independent statement timeout.
        let expiry = async {
            if remaining == u64::MAX {
                std::future::pending::<()>().await;
            } else {
                tokio::time::sleep(Duration::from_millis(remaining)).await;
            }
        };
        tokio::select! {
            _ = cancelled.wait_for(|ended| *ended) => return,
            _ = expiry => (),
            changed = deadline.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

pub(super) const CLOSED: &str =
    "Open this saved connection in the desktop to review or run SQL for this grant.";

fn changed() -> RestrictedReadError {
    RestrictedReadError::new(RestrictedReadErrorKind::SessionChanged, CHANGED).infrastructure()
}

fn inspect_timeout() -> RestrictedReadError {
    RestrictedReadError::new(
        RestrictedReadErrorKind::Unavailable,
        "The dedicated SQL connection review timed out.",
    )
    .infrastructure()
}

pub(in crate::mcp_clients) fn scope_engine(engine: &str) -> Option<RestrictedEngine> {
    match engine {
        "postgresql" => Some(RestrictedEngine::Postgresql),
        "mysql" => Some(RestrictedEngine::Mysql),
        "mariadb" => Some(RestrictedEngine::Mariadb),
        "sqlite" => Some(RestrictedEngine::Sqlite),
        _ => None,
    }
}

fn match_postgres_reader(
    expected: &administration::Identity,
    observed: &administration::Identity,
) -> std::result::Result<(), RestrictedReadError> {
    if observed != expected {
        return Err(changed());
    }
    Ok(())
}

async fn confirm_origin(
    workspaces: &crate::workspaces::Workspaces,
    bound: &NativeSqlBinding,
) -> std::result::Result<(), RestrictedReadError> {
    let scope = &bound.scope;
    scope.check(workspaces).await.map_err(|_| changed())?;
    match scope_engine(&scope.engine) {
        Some(RestrictedEngine::Postgresql) => {
            let expected = bound.postgres.as_ref().ok_or_else(changed)?;
            let observed = scope
                .observe_postgres_reader(workspaces)
                .await
                .map_err(|_| changed())?;
            match_postgres_reader(expected, &observed)
        }
        Some(RestrictedEngine::Mysql | RestrictedEngine::Mariadb) => scope
            .confirm_mysql_reader(workspaces)
            .await
            .map_err(|_| changed()),
        Some(RestrictedEngine::Sqlite) => Ok(()),
        _ => Err(changed()),
    }
}

async fn open_target<R: Runtime>(
    app: &AppHandle<R>,
    bound: &NativeSqlBinding,
) -> std::result::Result<RestrictedTarget, RestrictedReadError> {
    let unavailable =
        |message: String, sqlstate: Option<String>, native_code: Option<i32>| RestrictedReadError {
            kind: RestrictedReadErrorKind::Unavailable,
            sqlstate,
            native_code,
            message,
            infrastructure: true,
        };
    let registry = app.state::<crate::workspaces::Workspaces>();
    let scope = &bound.scope;
    scope.check(&registry).await.map_err(|_| changed())?;
    if scope.engine == "sqlite" {
        let scope = scope.clone();
        let file = tauri::async_runtime::spawn_blocking(move || scope.open_sqlite_read())
            .await
            .map_err(|_| changed())?
            .map_err(|e| unavailable(e, None, None))?;
        return Ok(RestrictedTarget::Sqlite(file));
    }
    let profiles = scope.profiles().ok_or_else(changed)?;
    let owner = Uuid::parse_str(&scope.connection_id).map_err(|_| changed())?;
    let database = scope.database.clone();
    let revision = scope.revision;
    let material = profiles
        .run(move |r| r.saved_material_for_database((owner, revision), &database))
        .await
        .map_err(|e| unavailable(e, None, None))?;
    if material.fields.initial_database() != scope.database
        || restricted_engine(material.fields.engine()) != scope_engine(&scope.engine)
    {
        return Err(changed());
    }
    match material.fields.engine() {
        ProfileEngine::Postgresql => {
            #[cfg(test)]
            let ca = profiles.fixture_ca();
            #[cfg(not(test))]
            let ca: Option<&[u8]> = None;
            let expected = bound.postgres.as_ref().ok_or_else(changed)?;
            let live = material
                .connect(ca)
                .await
                .map_err(|c| unavailable(c.message, c.sqlstate, c.server_code))?;
            let mut reader = live.session;
            datastratum_postgres::restricted_read::bind_origin(&mut reader, expected.clone());
            Ok(RestrictedTarget::Postgresql(reader))
        }
        ProfileEngine::Mysql | ProfileEngine::Mariadb => {
            let conn = material
                .connect_mysql_restricted()
                .await
                .map_err(|c| unavailable(c.message, c.sqlstate, c.server_code))?;
            if !scope.matches_mysql_reader(&conn) {
                RestrictedTarget::Mysql(conn).close();
                return Err(changed());
            }
            Ok(RestrictedTarget::Mysql(conn))
        }
        _ => Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unsupported,
            "This database does not support restricted SQL.",
        )
        .infrastructure()),
    }
}

async fn observe<R: Runtime>(
    app: &AppHandle<R>,
    bound: &NativeSqlBinding,
) -> std::result::Result<(RestrictedTarget, RestrictedIdentity), RestrictedReadError> {
    let mut target = open_target(app, bound).await?;
    let scope = &bound.scope;
    let mut identity = target
        .inspect()
        .await
        .map_err(RestrictedReadError::infrastructure)?;
    let workspaces = app.state::<crate::workspaces::Workspaces>();
    let native_database = if scope.engine == "sqlite" {
        &scope.name
    } else {
        &scope.database
    };
    if identity.database != *native_database
        || Some(identity.engine) != scope_engine(&scope.engine)
        || scope.check(&workspaces).await.is_err()
    {
        target.close();
        return Err(changed());
    }
    // SQLite reports the pinned file's basename. Present its database name as
    // `main` only after confirming the native handle's own identity above.
    identity.database.clone_from(&scope.database);
    Ok((target, identity))
}

async fn verified_target<R: Runtime>(
    app: &AppHandle<R>,
    bound: &NativeSqlBinding,
    expected: &RestrictedIdentity,
) -> std::result::Result<RestrictedTarget, RestrictedReadError> {
    confirm_origin(&app.state::<crate::workspaces::Workspaces>(), bound).await?;
    let (target, current) = observe(app, bound).await?;
    if current != *expected {
        target.close();
        return Err(changed());
    }
    Ok(target)
}

pub(in crate::mcp_clients) async fn inspect_scope<R: Runtime>(
    app: &AppHandle<R>,
    scope: CatalogBinding,
    client: &str,
    session: String,
) -> Result<Review> {
    let clients = app.state::<McpClients>();
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other connection reviews are in progress.")?;
    let workspaces = app.state::<crate::workspaces::Workspaces>();
    let (binding, identity) = timeout(INSPECT_LIMIT, async {
        let postgres = if scope.engine == "postgresql" {
            Some(
                scope
                    .observe_postgres_reader(&workspaces)
                    .await
                    .map_err(|_| changed())?,
            )
        } else {
            None
        };
        let binding = NativeSqlBinding { scope, postgres };
        if matches!(
            scope_engine(&binding.scope.engine),
            Some(RestrictedEngine::Mysql | RestrictedEngine::Mariadb)
        ) {
            confirm_origin(&workspaces, &binding).await?;
        }
        let (target, identity) = observe(app, &binding).await?;
        target.close();
        Ok::<_, RestrictedReadError>((binding, identity))
    })
    .await
    .map_err(|_| inspect_timeout().message)?
    .map_err(|e| e.message)?;
    let scope = &binding.scope;
    let owner = Uuid::parse_str(&scope.connection_id).map_err(|_| CHANGED)?;
    let environment = match scope.environment.as_str() {
        "production" => ProfileEnvironment::Production,
        "staging" => ProfileEnvironment::Staging,
        _ => ProfileEnvironment::Development,
    };
    let production = environment == ProfileEnvironment::Production;
    let enabled = clients.access(|r, _| Ok(r.production_enabled(owner, scope.revision)))?;
    let warnings = super::commands::review_warnings(&identity, production, enabled);
    Ok(Review {
        view: McpSqlReview {
            id: new_id(),
            client_id: client.into(),
            connection_id: scope.connection_id.clone(),
            connection_revision: scope.revision,
            connection_name: scope.name.clone(),
            environment,
            grantable: !production || enabled,
            warnings,
            identity: identity.clone(),
        },
        engine: identity.engine,
        database: scope.database.clone(),
        binding: Some(binding),
        session,
        owner,
        opened: Instant::now(),
    })
}

pub(in crate::mcp_clients) async fn recheck_review<R: Runtime>(
    app: &AppHandle<R>,
    review: &Review,
) -> Result<()> {
    let scope = review.binding.as_ref().ok_or(CHANGED)?;
    verify_scope(app, scope, &review.view.identity)
        .await
        .map_err(|e| e.message)
}

async fn verify_scope<R: Runtime>(
    app: &AppHandle<R>,
    scope: &NativeSqlBinding,
    identity: &RestrictedIdentity,
) -> std::result::Result<(), RestrictedReadError> {
    let clients = app.state::<McpClients>();
    let _permit = clients.readers.try_acquire().map_err(|_| {
        RestrictedReadError::new(
            RestrictedReadErrorKind::Unavailable,
            "Other connection reviews are in progress.",
        )
        .infrastructure()
    })?;
    let target = timeout(INSPECT_LIMIT, verified_target(app, scope, identity))
        .await
        .map_err(|_| inspect_timeout())??;
    target.close();
    Ok(())
}

pub(super) async fn recheck_result<R: Runtime>(
    app: &AppHandle<R>,
    session: Option<&str>,
    id: &str,
) -> Result<Option<CatalogBinding>> {
    let clients = app.state::<McpClients>();
    let Some((grant, scope, identity)) =
        clients.access(|r, _| r.sql_result_binding(session, id))?
    else {
        return Ok(None);
    };
    if let Err(error) = verify_scope(app, &scope, &identity).await {
        if error.kind == RestrictedReadErrorKind::SessionChanged {
            clients.access(|r, _| {
                r.end_sql_grant(&grant, "stale", "SQL result database session changed")
            })?;
        }
        return Err(error.message);
    }
    Ok(Some(scope.scope))
}
