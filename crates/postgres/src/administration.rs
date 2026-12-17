//! Bounded read-only observations of one PostgreSQL database and its effective login.
mod catalog;

use crate::{Session, TransactionStatus};
use datastratum_core::{
    AdminData, AdminError, AdminErrorKind as Kind, AdminPrivilege, AdminScope, AdminScopeKind,
    AdminServer, AdminSession,
};
use serde::Serialize;
use std::time::Duration;
use tokio_postgres::{Client, GenericClient, Row};

pub const SESSION_LIMIT: usize = 64;
pub const SCOPE_LIMIT: usize = 128;
pub const SESSION_BYTES: usize = 16 * 1024;
pub const SCOPE_BYTES: usize = 32 * 1024;
type Result<T> = std::result::Result<T, AdminError>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Identity {
    pub database_oid: u32,
    pub database: String,
    pub login_oid: u32,
    pub login: String,
    pub role_oid: u32,
    pub role: String,
    pub server_start: String,
}

pub struct CatalogDatabase {
    pub name: String,
    pub oid: u32,
    pub is_template: bool,
}

fn error(kind: Kind, message: &str) -> AdminError {
    AdminError {
        kind,
        message: message.into(),
        sqlstate: None,
    }
}

fn native(e: tokio_postgres::Error) -> AdminError {
    let code = e.code().map(|s| s.code().to_owned());
    let mut info = match code.as_deref() {
        Some("42501") => error(Kind::Denied, "PostgreSQL denied this metadata read."),
        Some("57014" | "55P03") => error(
            Kind::Timeout,
            "PostgreSQL interrupted the metadata read. Refresh when the database is available.",
        ),
        _ => error(
            Kind::Unavailable,
            "PostgreSQL could not complete this metadata read.",
        ),
    };
    info.sqlstate = code;
    info
}

const SETTINGS: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL search_path TO pg_catalog, pg_temp;
SET LOCAL statement_timeout TO '4s';
SET LOCAL lock_timeout TO '2s'";

// If interrupted mid-read, close the underlying session before anyone can
// reuse it. A native query-level error rolls back and returns an idle session.
struct Read<'a> {
    session: &'a mut Session,
    settled: bool,
}
impl Drop for Read<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.session.retire()
        }
    }
}

async fn read<T>(s: &mut Session, work: impl AsyncFnOnce(&Client) -> Result<T>) -> Result<T> {
    match s.transaction_status() {
        TransactionStatus::Idle => (),
        TransactionStatus::Unknown => {
            return Err(error(
                Kind::Unavailable,
                "The PostgreSQL metadata connection is closed.",
            ));
        }
        _ => {
            return Err(error(
                Kind::Busy,
                "Administration requires an idle metadata connection.",
            ));
        }
    }
    let mut guard = Read {
        session: s,
        settled: false,
    };
    let c = guard.session.client.as_ref().ok_or_else(|| {
        error(
            Kind::Unavailable,
            "The PostgreSQL metadata connection is closed.",
        )
    })?;
    let result = tokio::time::timeout(Duration::from_secs(12), async {
        c.batch_execute(SETTINGS).await.map_err(native)?;
        let result = work(c).await;
        c.batch_execute("ROLLBACK").await.map_err(native)?;
        Ok(result)
    })
    .await
    .map_err(|_| {
        error(
            Kind::Timeout,
            "The PostgreSQL metadata observation timed out.",
        )
    })??;
    if guard.session.transaction_status() != TransactionStatus::Idle {
        return Err(error(
            Kind::Unavailable,
            "The metadata connection did not return to an idle state.",
        ));
    }
    guard.settled = true;
    result
}

pub(crate) async fn current(c: &impl GenericClient) -> Result<Identity> {
    let row = c.query_one(catalog::IDENTITY, &[]).await.map_err(native)?;
    Ok(Identity {
        database_oid: row.get(0),
        database: row.get(1),
        login_oid: row.get(2),
        login: row.get(3),
        role_oid: row.get(4),
        role: row.get(5),
        server_start: row.get(6),
    })
}

/// Read the identity on the original Explorer session before opening a dedicated connection.
pub async fn identity(s: &mut Session) -> Result<Identity> {
    read(s, current).await
}

/// Bounded observations on the existing physical server session. An exact
/// lookup is independent of the listing limit and uses the same snapshot as
/// the original database and principal fingerprint.
pub async fn catalog_databases(
    s: &mut Session,
    exact: Option<&str>,
) -> Result<(Identity, Vec<CatalogDatabase>)> {
    if exact.is_some_and(|name| name.is_empty() || name.len() > 63 || name.contains('\0')) {
        return Err(error(
            Kind::Unavailable,
            "The PostgreSQL database name is invalid.",
        ));
    }
    read(s, async |c| {
        let identity = current(c).await?;
        let rows = c
            .query(
                r#"SELECT d.datname::text,d.oid,d.datistemplate FROM pg_catalog.pg_database d
               WHERE d.datallowconn AND pg_catalog.has_database_privilege(d.oid,'CONNECT')
                 AND ($1::text IS NULL OR d.datname::text COLLATE pg_catalog."C"=$1)
               ORDER BY d.datname::text COLLATE pg_catalog."C" LIMIT 1025"#,
                &[&exact],
            )
            .await
            .map_err(native)?;
        Ok((
            identity,
            rows.iter()
                .map(|row| CatalogDatabase {
                    name: row.get(0),
                    oid: row.get(1),
                    is_template: row.get(2),
                })
                .collect(),
        ))
    })
    .await
}

fn bounded<T: Serialize>(
    rows: Vec<Row>,
    limit: usize,
    bytes: usize,
    project: impl Fn(Row) -> T,
) -> Result<(Vec<T>, bool)> {
    let mut entries = Vec::new();
    let mut size = 2; // JSON array delimiters
    for row in rows {
        if entries.len() == limit {
            return Ok((entries, true));
        }
        let entry = project(row);
        size += usize::from(!entries.is_empty())
            + serde_json::to_vec(&entry)
                .map_err(|_| {
                    error(
                        Kind::Unavailable,
                        "The PostgreSQL observation could not be encoded.",
                    )
                })?
                .len();
        if size > bytes {
            return Ok((entries, true));
        }
        entries.push(entry);
    }
    Ok((entries, false))
}

async fn sessions(c: &Client, database: u32) -> Result<(Vec<AdminSession>, bool)> {
    let rows = c
        .query(catalog::SESSIONS, &[&database, &(SESSION_LIMIT as i64 + 1)])
        .await
        .map_err(native)?;
    bounded(rows, SESSION_LIMIT, SESSION_BYTES, |r| AdminSession {
        pid: r.get(0),
        login: r.get(1),
        is_self: r.get(2),
        readable: r.get(3),
        state: r.get(4),
        wait_type: r.get(5),
        wait_event: r.get(6),
        started_at: r.get(7),
    })
}

async fn scopes(c: &Client, database: u32) -> Result<(Vec<AdminScope>, bool)> {
    let rows = c
        .query(catalog::SCOPES, &[&database, &(SCOPE_LIMIT as i64 + 1)])
        .await
        .map_err(native)?;
    bounded(rows, SCOPE_LIMIT, SCOPE_BYTES, |r| {
        let (kind, names): (_, &[&str]) = match r.get::<_, i32>(0) {
            0 => (
                AdminScopeKind::Database,
                &["CONNECT", "CREATE", "TEMPORARY"],
            ),
            1 => (AdminScopeKind::Schema, &["USAGE", "CREATE"]),
            _ => (
                AdminScopeKind::Table,
                &["SELECT", "INSERT", "UPDATE", "DELETE"],
            ),
        };
        let grants: Vec<bool> = r.get(4);
        let columns: Vec<bool> = r.get(5);
        let privileges = names
            .iter()
            .zip(grants)
            .enumerate()
            .map(|(i, (name, granted))| AdminPrivilege {
                name: (*name).into(),
                granted,
                column_grant: !granted && columns.get(i) == Some(&true),
            })
            .collect();
        AdminScope {
            kind,
            oid: r.get(1),
            schema: (kind == AdminScopeKind::Table).then(|| r.get(2)),
            name: r.get(3),
            privileges,
        }
    })
}

// A missing SELECT on the activity view can deny Sessions while Server and
// Privileges remain readable. A failed rollback instead invalidates the whole read.
async fn section<T>(
    c: &Client,
    body: impl Future<Output = Result<(Vec<T>, bool)>>,
) -> Result<(Vec<T>, bool, Option<AdminError>)> {
    c.batch_execute("SAVEPOINT admin_section")
        .await
        .map_err(native)?;
    let result = body.await;
    if result.is_err() {
        c.batch_execute("ROLLBACK TO SAVEPOINT admin_section")
            .await
            .map_err(native)?;
    }
    c.batch_execute("RELEASE SAVEPOINT admin_section")
        .await
        .map_err(native)?;
    Ok(match result {
        Ok((items, limited)) => (items, limited, None),
        Err(e) => (Vec::new(), false, Some(e)),
    })
}

/// Collect one observation. The host publishes it only while the original Explorer owner is current.
pub async fn observe(s: &mut Session, expected: &Identity) -> Result<AdminData> {
    read(s, async |c| {
        let id = current(c).await?;
        if &id != expected {
            return Err(error(
                Kind::Stale,
                "The PostgreSQL database or role changed. Reopen Administration.",
            ));
        }
        let row = c
            .query_one(catalog::SERVER, &[&id.database_oid])
            .await
            .map_err(native)?;
        let server = AdminServer {
            database: id.database,
            login: id.login,
            role: id.role,
            version: row.get(0),
            version_number: row.get(1),
            encoding: row.get(2),
            time_zone: row.get(3),
            in_recovery: row.get(4),
            read_only: row.get(5),
            started_at: id.server_start,
        };
        if !server.read_only || server.version.len() > 1024 || server.time_zone.len() > 1024 {
            return Err(error(
                Kind::Unavailable,
                "The PostgreSQL server metadata is outside the supported observation limits.",
            ));
        }
        let (sessions, sessions_limited, sessions_error) =
            section(c, sessions(c, id.database_oid)).await?;
        let (scopes, scopes_limited, scopes_error) = section(c, scopes(c, id.database_oid)).await?;
        Ok(AdminData {
            observed_at: row.get(7),
            backend_pid: row.get(6),
            server,
            sessions,
            sessions_limited,
            sessions_error,
            scopes,
            scopes_limited,
            scopes_error,
        })
    })
    .await
}
