//! Direct verified-TLS connections for the two supported MySQL-protocol families.
//! The authenticated connection owns its verified database and identity observation.
mod catalog;
pub mod comparison;
mod diagram_schema;
mod editor;
pub mod restricted_read;
mod table;
pub mod transfer;
pub use catalog::{
    CatalogAuthority, CatalogColumn, CatalogError, CatalogFailure, CatalogObject, ColumnPage,
    ObjectPage,
};
pub use editor::{
    EDITOR_BATCH_BYTES, EditorCancel, EditorError, EditorFailure, MysqlEditor, NativeSet,
    RetainedRows, SessionState, StatementOutcome,
};
pub use table::{
    HIDDEN_TRIGGERS, INSERT_BLOCKER, MovementColumn, MovementDefinition, MovementForeignKey,
    MovementIndex, MovementReadLimit, MovementTable, MovementUpdateReference, MovementWrite,
    TABLE_GRID_COLUMN_LIMIT, TableApply, TableCancel, TableColumn, TableError, TableFailure,
    TableGridApply, TableGridBatch, TableGridCursor, TableGridEvidence, TableGridRead, TablePage,
    TableReview,
};

use mysql_async::{Conn, DriverError, IoError, OptsBuilder, SslOpts, Value, prelude::Queryable};
use std::{fmt, sync::Arc, time::Duration};
use tokio::time::timeout;

const IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REPORT_BYTES: usize = 256;
const MAX_CA_BYTES: usize = 256 * 1024;
const OBSERVE: &str = "SELECT VERSION(), @@version_comment, DATABASE()";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Family {
    Mysql,
    Mariadb,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    pub family: Option<Family>,
    pub version: String,
    pub comment: String,
    pub database: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Connection,
    Tls,
    Authentication,
    UnknownDatabase,
    AccessDenied,
    Unavailable,
    Mismatch,
    Unknown,
    Conflicting,
    DatabaseMismatch,
    CharacterSet,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Error {
    pub kind: Failure,
    pub code: Option<u16>,
    pub sqlstate: Option<String>,
    pub report: Option<Report>,
}

impl Error {
    fn new(kind: Failure) -> Self {
        Self {
            kind,
            code: None,
            sqlstate: None,
            report: None,
        }
    }

    fn from_driver(error: mysql_async::Error, context: Failure) -> Self {
        use mysql_async::Error as Driver;
        match error {
            Driver::Server(server) => {
                // The free-form server message can contain account details or query text.
                let kind = if context == Failure::Unavailable {
                    context
                } else {
                    match server.code {
                        1045 | 1698 => Failure::Authentication,
                        1044 => Failure::AccessDenied,
                        1049 => Failure::UnknownDatabase,
                        _ => context,
                    }
                };
                let valid_state = server.state.len() == 5
                    && server
                        .state
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
                Self {
                    kind,
                    code: Some(server.code),
                    sqlstate: valid_state.then_some(server.state),
                    report: None,
                }
            }
            Driver::Driver(DriverError::NoClientSslFlagFromServer)
            | Driver::Io(IoError::Tls(_)) => Self::new(Failure::Tls),
            Driver::Io(IoError::Io(e))
                if context == Failure::Connection
                    && e.kind() == std::io::ErrorKind::InvalidData =>
            {
                Self::new(Failure::Tls)
            }
            Driver::Driver(
                DriverError::UnknownAuthPlugin { .. }
                | DriverError::MysqlOldPasswordDisabled
                | DriverError::CleartextPluginDisabled,
            ) => Self::new(Failure::Authentication),
            _ => Self::new(context),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self.kind {
            Failure::Connection => "The database connection is unavailable.",
            Failure::Tls => "The TLS endpoint or certificate could not be verified.",
            Failure::Authentication => "Database authentication failed.",
            Failure::UnknownDatabase => "The requested database does not exist.",
            Failure::AccessDenied => "Access to the requested database was denied.",
            Failure::Unavailable => "The server identity observation was unavailable.",
            Failure::Mismatch => "The server reported a different database family.",
            Failure::Unknown => "The reported server distribution is unrecognized.",
            Failure::Conflicting => {
                "The version and distribution report conflicting database families."
            }
            Failure::DatabaseMismatch => {
                "The selected database differs from the requested database."
            }
            Failure::CharacterSet => {
                "The server did not keep the utf8mb4 client character set, so SQL text could be read differently than it was written."
            }
        };
        f.write_str(text)
    }
}
impl std::error::Error for Error {}

fn numeric_version(value: &str) -> bool {
    let mut parts = value.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    }) && parts.next().is_none()
}

// Debian's MariaDB 11.8 packages include the package revision and origin in
// VERSION(). The comment alone is not sufficient evidence of a distribution.
fn debian_mariadb_version(version: &str) -> bool {
    let Some((base, revision)) = version
        .strip_suffix(" from debian")
        .and_then(|v| v.split_once("-mariadb-0+deb"))
    else {
        return false;
    };
    let Some((release, update)) = revision.split_once('u') else {
        return false;
    };
    numeric_version(base)
        && [release, update]
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn classify(version: &str, comment: &str) -> Result<Family, Failure> {
    let v = version.to_ascii_lowercase();
    if debian_mariadb_version(&v) {
        // Exact @@version_comment from the signed Debian package, independent
        // of the profile family, the requested database and TLS verification.
        return match comment {
            "-- Please help get to 10k stars at https://github.com/MariaDB/Server" => {
                Ok(Family::Mariadb)
            }
            c if c.eq_ignore_ascii_case("MySQL Community Server - GPL") => {
                Err(Failure::Conflicting)
            }
            _ => Err(Failure::Unknown),
        };
    }
    let maria = v.split_once("-mariadb").is_some_and(|(base, tail)| {
        numeric_version(base)
            && (tail.is_empty()
                || (tail.len() > 1
                    && tail.starts_with(['-', '+'])
                    && tail[1..]
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))))
    });
    let mysql = numeric_version(version);
    let maria_comment = comment.eq_ignore_ascii_case("mariadb.org binary distribution");
    let mysql_comment = comment.eq_ignore_ascii_case("MySQL Community Server - GPL");
    match (mysql, maria, mysql_comment, maria_comment) {
        (true, _, true, _) => Ok(Family::Mysql),
        (_, true, _, true) => Ok(Family::Mariadb),
        (true, _, _, true) | (_, true, true, _) => Err(Failure::Conflicting),
        _ => Err(Failure::Unknown),
    }
}

fn validate(configured: Family, requested: &str, mut report: Report) -> Result<Report, Error> {
    let kind = match classify(&report.version, &report.comment) {
        Ok(family) => {
            report.family = Some(family);
            if family != configured {
                Failure::Mismatch
            } else if report.database.as_deref() != Some(requested).filter(|name| !name.is_empty())
            {
                Failure::DatabaseMismatch
            } else {
                return Ok(report);
            }
        }
        Err(kind) => kind,
    };
    Err(Error {
        report: Some(report),
        ..Error::new(kind)
    })
}

fn text(value: Option<&Value>) -> Result<String, Error> {
    let Some(Value::Bytes(bytes)) = value else {
        return Err(Error::new(Failure::Unavailable));
    };
    let s = std::str::from_utf8(bytes).map_err(|_| Error::new(Failure::Unavailable))?;
    if s.is_empty() || s.len() > MAX_REPORT_BYTES || s.chars().any(char::is_control) {
        return Err(Error::new(Failure::Unavailable));
    }
    Ok(s.to_owned())
}

/// A server can force a multibyte client character set (`init_connect='SET
/// NAMES gbk'`, `skip-character-set-client-handshake`) in which the last byte
/// of a UTF-8 character absorbs a following backtick or quote. Set utf8mb4 and
/// confirm it, in one round trip, before any generated or submitted SQL.
async fn utf8mb4(conn: &mut Conn) -> Result<(), Error> {
    let failure = |e| Error::from_driver(e, Failure::Unavailable);
    let mut response = conn
        .query_iter(
            "SET NAMES utf8mb4; SELECT @@session.character_set_client, \
             @@session.character_set_connection, @@session.character_set_results",
        )
        .await
        .map_err(failure)?;
    let mut observed = Vec::new();
    while !response.is_empty() {
        observed.extend(
            response
                .collect::<(String, String, String)>()
                .await
                .map_err(failure)?,
        );
    }
    match observed.as_slice() {
        [(a, b, c)] if [a, b, c].iter().all(|c| *c == "utf8mb4") => Ok(()),
        _ => Err(Error::new(Failure::CharacterSet)),
    }
}

async fn observe(conn: &mut Conn) -> Result<Report, Error> {
    let failure = |e| Error::from_driver(e, Failure::Unavailable);
    let mut response = conn.query_iter(OBSERVE).await.map_err(failure)?;
    if response.columns_ref().len() != 3 {
        return Err(Error::new(Failure::Unavailable));
    }
    let row = response
        .next()
        .await
        .map_err(failure)?
        .ok_or_else(|| Error::new(Failure::Unavailable))?;
    let report = Report {
        family: None,
        version: text(row.as_ref(0))?,
        comment: text(row.as_ref(1))?,
        database: match row.as_ref(2) {
            Some(Value::NULL) => None,
            value => Some(text(value)?),
        },
    };
    if response.next().await.map_err(failure)?.is_some() || !response.is_empty() {
        return Err(Error::new(Failure::Unavailable));
    }
    Ok(report)
}

pub struct MysqlConnection {
    socket_id: uuid::Uuid,
    /// Logical database port. Through SSH the driver dials a loopback forward.
    port: u16,
    /// Keeps this session's SSH forward open for its connection and for any
    /// control connection made with the same options.
    forward: Option<Arc<datastratum_ssh::Forward>>,
    transfer: transfer::State,
    conn: Conn,
    report: Report,
    catalog_authority: Option<catalog::CatalogAuthority>,
    usable: bool,
}

fn verified_tls(ca_pem: Option<&[u8]>) -> Result<SslOpts, Error> {
    let ssl = match ca_pem {
        None => SslOpts::default(),
        Some(pem) if !pem.is_empty() && pem.len() <= MAX_CA_BYTES => SslOpts::default()
            .with_disable_built_in_roots(true)
            .with_root_certs(vec![pem.to_vec().into()]),
        _ => return Err(Error::new(Failure::Tls)),
    };
    // mysql_async uses the process provider for both its socket and its
    // WebPKI verifier. Other desktop drivers may also compile aws-lc-rs.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Concurrent connections may win installation. Honour that provider.
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    Ok(ssl)
}

/// The largest packet a connection accepts, by what the connection is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packets {
    /// Profile checks, catalog and other bounded reads: 16 KiB.
    Session,
    /// Table and transfer connections: 8 MiB.
    Editor,
    /// Interactive SQL results may contain values too large to display. Read
    /// their bounded wire packets before omitting those values from the grid.
    EditorQuery,
    /// Restricted reads of caller-supplied SQL: 1 MiB, four times the largest
    /// byte cap, so the byte cap rather than the packet limit decides whether
    /// a row is returned or the result is truncated.
    RestrictedRead,
}

impl Packets {
    pub const fn limit(self) -> usize {
        match self {
            Self::Session => 16 * 1024,
            Self::Editor => 8 * 1024 * 1024,
            Self::EditorQuery => 16 * 1024 * 1024,
            Self::RestrictedRead => 1024 * 1024,
        }
    }
}

const _: () = assert!(
    Packets::RestrictedRead.limit() >= 4 * datastratum_core::RESTRICTED_READ_MAX_BYTES as usize
);

impl MysqlConnection {
    pub async fn connect(
        family: Family,
        host: &str,
        port: u16,
        database: &str,
        username: &str,
        password: &[u8],
        ca_pem: Option<&[u8]>,
    ) -> Result<Self, Error> {
        Self::admit(
            family,
            host,
            port,
            database,
            username,
            Some(password),
            true,
            ca_pem,
            16 * 1024,
            None,
        )
        .await
    }

    /// Open a profile connection, optionally through an owned SSH forward.
    /// TLS still verifies `host`; only the dialed address is the forward.
    #[allow(clippy::too_many_arguments)]
    pub async fn connect_via(
        family: Family,
        host: &str,
        port: u16,
        database: &str,
        username: &str,
        password: &[u8],
        ca_pem: Option<&[u8]>,
        forward: Option<Arc<datastratum_ssh::Forward>>,
        packets: Packets,
    ) -> Result<Self, Error> {
        Self::admit(
            family,
            host,
            port,
            database,
            username,
            Some(password),
            true,
            ca_pem,
            packets.limit(),
            forward,
        )
        .await
    }

    pub async fn connect_for_editor(
        family: Family,
        host: &str,
        port: u16,
        database: &str,
        username: &str,
        password: &[u8],
        ca_pem: Option<&[u8]>,
    ) -> Result<Self, Error> {
        Self::admit(
            family,
            host,
            port,
            database,
            username,
            Some(password),
            true,
            ca_pem,
            8 * 1024 * 1024,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn connect_saved(
        family: Family,
        host: &str,
        port: u16,
        database: &str,
        username: &str,
        password: Option<&[u8]>,
        tls: bool,
        ca_pem: Option<&[u8]>,
        forward: Option<Arc<datastratum_ssh::Forward>>,
        packets: Packets,
    ) -> Result<Self, Error> {
        Self::admit(
            family,
            host,
            port,
            database,
            username,
            password,
            tls,
            ca_pem,
            packets.limit(),
            forward,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn admit(
        family: Family,
        host: &str,
        port: u16,
        database: &str,
        username: &str,
        password: Option<&[u8]>,
        tls: bool,
        ca_pem: Option<&[u8]>,
        packet_limit: usize,
        forward: Option<Arc<datastratum_ssh::Forward>>,
    ) -> Result<Self, Error> {
        // The native prompt accepts text. Keep the credential out of URLs and error messages.
        if host.is_empty()
            || host.len() > 253
            || port == 0
            || username.is_empty()
            || [host, database, username]
                .iter()
                .any(|s| s.chars().any(char::is_control))
            || database.len() > MAX_REPORT_BYTES
            || (!tls && ca_pem.is_some())
        {
            return Err(Error::new(Failure::Connection));
        }
        let pass = password
            .map(|password| {
                if password.is_empty() || password.contains(&0) {
                    return Err(Error::new(Failure::Authentication));
                }
                std::str::from_utf8(password).map_err(|_| Error::new(Failure::Authentication))
            })
            .transpose()?;
        let ssl = tls.then(|| verified_tls(ca_pem)).transpose()?;
        // The TLS server name is always `host`. A forward only replaces the
        // resolved address and port the driver dials.
        let (dial_ips, dial_port) = match &forward {
            Some(forward) => (Some(vec![forward.address().ip()]), forward.address().port()),
            None => (None, port),
        };
        let opts = OptsBuilder::default()
            .ip_or_hostname(host)
            .resolved_ips(dial_ips)
            .tcp_port(dial_port)
            .prefer_socket(false)
            .db_name(Some(database).filter(|name| !name.is_empty()))
            .user(Some(username))
            .pass(pass)
            .ssl_opts(ssl)
            .max_allowed_packet(Some(packet_limit))
            .wait_timeout(Some(28_800))
            .stmt_cache_size(2);
        let mut conn = timeout(IO_TIMEOUT, Conn::new(opts))
            .await
            .map_err(|_| Error::new(Failure::Connection))?
            .map_err(|e| Error::from_driver(e, Failure::Connection))?;
        let checked = timeout(IO_TIMEOUT, async {
            utf8mb4(&mut conn).await?;
            observe(&mut conn).await
        })
        .await
        .map_err(|_| Error::new(Failure::Unavailable))
        .and_then(|observed| observed)
        .and_then(|report| validate(family, database, report));
        match checked {
            Ok(report) => {
                let catalog_authority = catalog::observe_authority(&mut conn, &report).await?;
                Ok(Self {
                    socket_id: uuid::Uuid::new_v4(),
                    port,
                    forward,
                    transfer: transfer::State::Idle,
                    conn,
                    report,
                    catalog_authority,
                    usable: true,
                })
            }
            Err(error) => {
                let _ = timeout(IO_TIMEOUT, conn.disconnect()).await;
                Err(error)
            }
        }
    }
    pub fn report(&self) -> &Report {
        &self.report
    }
    pub async fn ping(&mut self) -> Result<(), Error> {
        if !self.usable {
            return Err(Error::new(Failure::Connection));
        }
        timeout(IO_TIMEOUT, self.conn.ping())
            .await
            .map_err(|_| Error::new(Failure::Connection))?
            .map_err(|e| Error::from_driver(e, Failure::Connection))
    }
    pub async fn close(self) -> Result<(), Error> {
        timeout(IO_TIMEOUT, self.conn.disconnect())
            .await
            .map_err(|_| Error::new(Failure::Connection))?
            .map_err(|error| Error::from_driver(error, Failure::Connection))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MYSQL: &str = "MySQL Community Server - GPL";
    const MARIA: &str = "mariadb.org binary distribution";
    #[test]
    fn verified_tls_installs_a_provider_for_implicit_driver_builders() {
        // The desktop also builds aws-lc-rs for TDS. With both backends enabled,
        // an implicit builder panics unless connection setup selects a provider.
        let _options = verified_tls(None).unwrap();
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
        let _builder = rustls::ClientConfig::builder();
    }

    #[test]
    fn accepts_only_consistent_upstream_reports() {
        assert_eq!(classify("8.4.13", MYSQL), Ok(Family::Mysql));
        assert_eq!(
            classify("11.4.8-MariaDB-ubu2404", MARIA),
            Ok(Family::Mariadb)
        );
        assert_eq!(classify("10.11.9-MariaDB", MARIA), Ok(Family::Mariadb));
        assert_eq!(classify("11.4.8-MariaDB", MYSQL), Err(Failure::Conflicting));
        assert_eq!(classify("8.4.13", MARIA), Err(Failure::Conflicting));
        for (v, comment) in [
            ("8.4", MYSQL),
            ("x8.4.13", MYSQL),
            ("8.4.13", "unrecognized"),
            ("11.4.8-MariaDBjunk", MARIA),
        ] {
            assert_eq!(classify(v, comment), Err(Failure::Unknown));
        }
    }

    #[test]
    fn debian_mariadb_requires_the_complete_package_and_distribution_pair() {
        const VERSION: &str = "11.8.9-MariaDB-0+deb13u1 from Debian";
        const COMMENT: &str =
            "-- Please help get to 10k stars at https://github.com/MariaDB/Server";
        assert_eq!(classify(VERSION, COMMENT), Ok(Family::Mariadb));
        assert_eq!(classify(VERSION, MYSQL), Err(Failure::Conflicting));
        for (version, comment) in [
            (VERSION, "Debian"),
            (VERSION, "unknown"),
            ("8.4.13", COMMENT),
            ("11.8.9-MariaDB-ubu2404", COMMENT),
            ("11.8.9-MariaDB-0+deb13u1", COMMENT),
            ("11.8.9-MariaDB-0+deb13u from Debian", COMMENT),
            ("11.8.9-MariaDB-0+debu1 from Debian", COMMENT),
            ("11.8.9-MariaDB-0+deb13u1 from Debian extra", COMMENT),
            ("11.8-MariaDB-0+deb13u1 from Debian", COMMENT),
        ] {
            assert_eq!(classify(version, comment), Err(Failure::Unknown));
        }
        let report = Report {
            family: None,
            version: VERSION.into(),
            comment: COMMENT.into(),
            database: Some("orders".into()),
        };
        assert_eq!(
            validate(Family::Mysql, "orders", report.clone())
                .unwrap_err()
                .kind,
            Failure::Mismatch
        );
        assert_eq!(
            validate(Family::Mariadb, "elsewhere", report)
                .unwrap_err()
                .kind,
            Failure::DatabaseMismatch
        );
    }

    #[test]
    fn the_selected_database_must_match_exactly() {
        let report = Report {
            family: None,
            version: "8.4.13".into(),
            comment: MYSQL.into(),
            database: Some("OTHER".into()),
        };
        let error = validate(Family::Mysql, "other", report).unwrap_err();
        assert_eq!(error.kind, Failure::DatabaseMismatch);
        assert_eq!(error.report.unwrap().family, Some(Family::Mysql));
    }

    #[test]
    fn invalid_or_overlong_values_never_enter_the_report() {
        for bytes in [vec![], vec![255], vec![b'x'; 257], b"bad\nreport".to_vec()] {
            assert_eq!(
                text(Some(&Value::Bytes(bytes))).unwrap_err().kind,
                Failure::Unavailable
            );
        }
    }

    #[test]
    fn diagnostics_drop_server_messages_and_invalid_sqlstates() {
        let error = mysql_async::Error::Server(mysql_async::ServerError {
            code: 1045,
            state: "wrong state".into(),
            message: "synthetic-private-detail".into(),
        });
        let error = Error::from_driver(error, Failure::Connection);
        assert_eq!(error.kind, Failure::Authentication);
        assert_eq!(error.code, Some(1045));
        assert!(error.sqlstate.is_none());
        assert!(!format!("{error:?} {error}").contains("synthetic-private-detail"));
    }
}
