//! Desktop commands for SQL query grants. Credentials and execution stay native.
use super::*;
use datastratum_core::{McpSqlConnection, McpSqlState, RestrictedIdentity};
use tauri::{AppHandle, Manager, Runtime};
use tokio::time::timeout;

const INSPECT_LIMIT: Duration = Duration::from_secs(20);

async fn state<R: Runtime>(app: &AppHandle<R>) -> Result<McpSqlState> {
    let clients = app.state::<McpClients>();
    let summaries = app.state::<Profiles>().run(|r| r.summary(None)).await?;
    clients.access(|r, now| {
        let connections = summaries
            .iter()
            .filter_map(|s| {
                let owner = Uuid::parse_str(&s.id).ok()?;
                let engine = s.fields.engine();
                Some(McpSqlConnection {
                    id: s.id.clone(),
                    revision: s.revision,
                    name: s.fields.name.clone(),
                    engine: engine_name(engine).into(),
                    environment: s.fields.environment,
                    database: s.fields.database.clone(),
                    production_enabled: r.production_enabled(owner, s.revision),
                    supported: restricted_engine(engine).is_some(),
                })
            })
            .collect();
        let (grants, results) = r.sql_views(&clients.clock, now);
        Ok(McpSqlState {
            connections,
            grants,
            results,
            activity: r.store.sql_activity()?,
        })
    })
}

#[tauri::command]
pub(crate) async fn mcp_sql_state<R: Runtime>(app: AppHandle<R>) -> Result<McpSqlState> {
    state(&app).await
}

/// Observe natively which login and role submitted SQL would run as.
#[tauri::command]
pub(crate) async fn mcp_sql_inspect<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    connection_id: String,
) -> Result<McpSqlReview> {
    let clients = app.state::<McpClients>();
    let session = clients.access(|r, _| r.comparison_session(&client_id))?;
    let owner = crate::profiles::id(&connection_id)?;
    let (revision, fields, _, authority) = app
        .state::<Profiles>()
        .run(move |r| r.migration_profile(owner))
        .await?;
    let engine = restricted_engine(fields.engine()).ok_or(
        "MongoDB, Redis and Valkey connections accept structured reads only. SQL query grants are unavailable.",
    )?;
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other connection reviews are in progress.")?;
    let identity = timeout(INSPECT_LIMIT, async {
        let mut target = dispatch::connect(&app, owner, revision, &authority).await?;
        let identity = target.inspect().await;
        target.close();
        identity
    })
    .await
    .map_err(|_| "The connection review timed out.")?
    .map_err(|e| e.message)?;
    let production = fields.environment == ProfileEnvironment::Production;
    let enabled = clients.access(|r, _| Ok(r.production_enabled(owner, revision)))?;
    let warnings = review_warnings(&identity, production, enabled);
    let view = McpSqlReview {
        id: new_id(),
        client_id: client_id.clone(),
        connection_id,
        connection_revision: revision,
        connection_name: fields.name.clone(),
        environment: fields.environment,
        grantable: !identity.superuser
            && !identity.reads_other_sessions
            && (!production || enabled),
        identity,
        warnings,
    };
    clients.access(|r, _| {
        if r.comparison_session(&client_id)? != session {
            return Err(UNPAIRED.into());
        }
        Ok(r.insert_sql_review(view, session.clone(), owner, authority, engine))
    })
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn mcp_sql_grant<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    review_id: String,
    minutes: u64,
    caps: RestrictedReadCaps,
    automatic_release: bool,
    consent: bool,
    acknowledge_write: bool,
) -> Result<McpSqlState> {
    if !consent {
        return Err(
            "Confirm that this client may submit its own read-only SQL to this connection.".into(),
        );
    }
    let clients = app.state::<McpClients>();
    let (owner, revision, authority) =
        clients.access(|r, _| r.sql_review_binding(&client_id, &review_id))?;
    app.state::<Profiles>()
        .check_migration_profile((owner, revision), &authority)
        .map_err(|_| CHANGED)?;
    if !dispatch::connection_open(&app, owner, revision).await {
        return Err(dispatch::CLOSED.into());
    }
    clients.access(|r, now| {
        r.grant_sql(
            &client_id,
            &review_id,
            minutes,
            caps,
            automatic_release,
            acknowledge_write,
            &clients.clock,
            now,
        )
    })?;
    state(&app).await
}

#[tauri::command]
pub(crate) async fn mcp_sql_revoke<R: Runtime>(
    app: AppHandle<R>,
    grant_id: String,
) -> Result<McpSqlState> {
    app.state::<McpClients>()
        .access(|r, _| r.end_sql_grant(&grant_id, "revoked", "SQL query grant revoked"))?;
    state(&app).await
}

#[tauri::command]
pub(crate) async fn mcp_sql_release<R: Runtime>(
    app: AppHandle<R>,
    result_id: String,
) -> Result<McpSqlState> {
    let clients = app.state::<McpClients>();
    clients.access(|r, now| r.release_sql(&result_id, &clients.clock, now))?;
    state(&app).await
}

#[tauri::command]
pub(crate) async fn mcp_sql_decline<R: Runtime>(
    app: AppHandle<R>,
    result_id: String,
) -> Result<McpSqlState> {
    app.state::<McpClients>()
        .access(|r, _| r.decline_sql(&result_id))?;
    state(&app).await
}

/// A grant suspended by its failure budget continues only on the operator's word.
#[tauri::command]
pub(crate) async fn mcp_sql_resume<R: Runtime>(
    app: AppHandle<R>,
    grant_id: String,
) -> Result<McpSqlState> {
    let clients = app.state::<McpClients>();
    clients.access(|r, now| r.resume_sql(&grant_id, &clients.clock, now))?;
    state(&app).await
}

/// Production connections stay excluded until enabled for this exact revision.
#[tauri::command]
pub(crate) async fn mcp_sql_production<R: Runtime>(
    app: AppHandle<R>,
    connection_id: String,
    revision: u32,
    enabled: bool,
) -> Result<McpSqlState> {
    let owner = crate::profiles::id(&connection_id)?;
    let (current, fields, _, _) = app
        .state::<Profiles>()
        .run(move |r| r.migration_profile(owner))
        .await?;
    if current != revision {
        return Err("This connection changed. Reload the connection list.".into());
    }
    if enabled && fields.environment != ProfileEnvironment::Production {
        return Err("Only production connections need this setting.".into());
    }
    app.state::<McpClients>()
        .access(|r, _| r.set_sql_production(owner, revision, enabled))?;
    state(&app).await
}

/// What the operator must know before granting SQL access to this login.
pub(super) fn review_warnings(
    identity: &RestrictedIdentity,
    production: bool,
    enabled: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if identity.superuser {
        warnings.push(format!(
            "{} is a superuser or can become one. SQL query grants are refused for this login.",
            identity.login
        ));
    }
    if identity.reads_other_sessions {
        warnings.push(format!(
            "{} can read other accounts' statements, the binary log or the account table's password hashes (on MySQL and MariaDB: PROCESS, replication privileges, or SELECT on all databases or on mysql, sys or performance_schema; on PostgreSQL: pg_read_all_stats, pg_monitor, pg_read_all_data or SELECT on pg_authid). SQL query grants are refused for this login.",
            identity.login
        ));
    }
    if identity.can_write {
        warnings.push(format!(
            "{} holds privileges that can change data or schema ({}). Submitted statements run in a read-only transaction the database enforces, and routine calls are refused, but prefer a login without these privileges.",
            identity.role,
            identity.write_privileges.join(", ")
        ));
    }
    if !identity.assumable_roles.is_empty() {
        warnings.push(format!(
            "This login can assume {}. Submitted SQL may switch to those roles.",
            identity.assumable_roles.join(", ")
        ));
    }
    if production {
        warnings.push(if enabled {
            "Production connection. SQL grants are enabled for this revision.".into()
        } else {
            "Production connection. Enable SQL grants for this connection before granting.".into()
        });
    }
    if identity.signals_sessions {
        warnings.push(format!(
            "Submitted SQL can cancel or end other sessions of {}, including DataStratum's own editor sessions on this connection. Statements naming these functions are refused, but that is not a guarantee. Grant a dedicated low-privilege login.",
            identity.login
        ));
    }
    warnings
}
