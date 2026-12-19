//! PostgreSQL adapter for trusted Rust application services.
//!
//! An operation exclusively borrows its editor session. It prepares one native
//! statement, binds its parameters and streams bounded pages to an async sink.
//! A dropped operation with an in-flight request retires the physical session.

pub mod administration;
pub mod ai_context;
pub mod backup;
pub mod comparison;
pub mod designer;
mod diagram_schema;
mod discovery;
mod estimate;
pub mod index_proposal;
mod live_diagram;
pub mod migration;
mod page;
mod parameter;
pub mod private_fixture;
pub mod restricted_read;
pub mod row_proposal;
pub mod row_read;
pub mod snapshot;
pub mod ssh;
pub mod table;
pub mod transfer;
mod transport;
mod value;

pub use estimate::{EstimateError, EstimatedPlan};
pub use page::PageLimits;
pub use parameter::EditorParameter;
pub use tokio_postgres::Config;
pub use tokio_postgres::types::ToSql;
pub use transport::MAX_FRAME_BYTES;
pub use value::binary_result_type;

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use datastratum_core::{Column, OperationState, ResultPage};
use futures_util::TryStreamExt;
use native_tls::{Certificate, Protocol, TlsConnector};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_postgres::config::{Host, SslMode, SslNegotiation};
use tokio_postgres::error::ErrorPosition;
use tokio_postgres::{CancelToken, Client, Connection, Error as NativeError};

#[derive(Error)]
pub enum Error {
    #[error("PostgreSQL {severity} (SQLSTATE {sqlstate})")]
    Database {
        sqlstate: String,
        severity: String,
        /// Native messages can contain database/user data. Only show on request.
        message: String,
        position: Option<u32>,
    },
    #[error("connection or TLS negotiation failed")]
    Connection,
    #[error("the verified PostgreSQL TLS handshake failed")]
    Tls,
    #[error("a TCP host is required for certificate verification")]
    MissingTlsHost,
    #[error("a single literal loopback address is required for a plaintext fixture")]
    InvalidFixtureHost,
    #[error("the PostgreSQL session is closed")]
    SessionClosed,
    #[error("PostgreSQL did not report the settings needed to parse editor SQL")]
    MissingEditorDialect,
    #[error("the server outcome could not be established after dispatch")]
    OutcomeUnknown,
    #[error("the operation was cancelled before statement dispatch")]
    CancelledBeforeDispatch,
    #[error("page limits are outside the supported bounds")]
    InvalidLimits,
    #[error("the number of supplied parameters does not match the prepared statement")]
    ParameterCount,
    #[error("the prepared PostgreSQL result no longer describes the reviewed relation")]
    ResultShapeChanged,
    #[error("a bound parameter does not match its PostgreSQL type")]
    ParameterType,
    #[error("the deadline elapsed before PostgreSQL confirmed the statement outcome")]
    Deadline,
    #[error("a result row exceeds the page byte budget")]
    RowTooLarge,
    #[error("a PostgreSQL server frame exceeded the 8 MiB native input limit")]
    FrameTooLarge,
    #[error("invalid native PostgreSQL value of type {0}")]
    InvalidValue(String),
    #[error("the result consumer closed before completion")]
    ConsumerClosed,
    #[error("the result consumer closed before statement dispatch")]
    ConsumerClosedBeforeDispatch,
    /// Raised before dispatch for an operation that requires text values.
    #[error(
        "These result columns have no exact text form in this export: {0}. Cast them to text in the query to export them. The statement was not run."
    )]
    NoTextForm(String),
    #[error("PostgreSQL completed the statement, but delivery of the final page failed")]
    Delivery {
        completion: Completion,
        acknowledged_rows: u64,
    },
    #[error("PostgreSQL rolled back the requested transaction commit")]
    TransactionRolledBack { transaction: TransactionStatus },
    #[error("the metadata page size must be between 1 and 1000")]
    InvalidMetadataLimit,
    #[error(transparent)]
    Diagram(#[from] datastratum_core::DiagramCatalogError),
    #[error("Changing the PostgreSQL table requires its owner role.")]
    DiagramSchemaOwner,
    #[error(
        "PostgreSQL did not confirm that it rolled back the open transaction before the session closed."
    )]
    RollbackUnconfirmed,
    #[error(
        "PostgreSQL did not answer before the session closed, so it is not confirmed that the session ended."
    )]
    EndUnconfirmed,
}

// Debug and Display are safe for normal logs. Explicit access to the native
// database message is separate from either formatting pathway.
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Error {
    fn native(error: NativeError, dispatched: bool) -> Self {
        if let Some(db) = error.as_db_error() {
            return Self::Database {
                sqlstate: db.code().code().to_owned(),
                severity: db.severity().to_owned(),
                message: db.message().to_owned(),
                position: match db.position() {
                    Some(ErrorPosition::Original(pos)) => Some(*pos),
                    _ => None,
                },
            };
        }
        if !dispatched {
            let mut cause = std::error::Error::source(&error);
            while let Some(source) = cause {
                if source.is::<native_tls::Error>() {
                    return Self::Tls;
                }
                cause = source.source();
            }
        }
        if std::error::Error::source(&error)
            .is_some_and(|cause| cause.is::<tokio_postgres::types::WrongType>())
        {
            return Self::ParameterType;
        }
        if dispatched {
            Self::OutcomeUnknown
        } else {
            Self::Connection
        }
    }

    pub fn operation_state(&self) -> OperationState {
        match self {
            Self::Database { sqlstate, .. } if sqlstate == "57014" => OperationState::Cancelled,
            Self::Database { sqlstate, .. }
                if sqlstate.starts_with("08")
                    || matches!(sqlstate.as_str(), "40003" | "57P01" | "57P02" | "57P04") =>
            {
                OperationState::OutcomeUnknown
            }
            Self::CancelledBeforeDispatch => OperationState::Cancelled,
            Self::Delivery { .. } => OperationState::Completed,
            Self::OutcomeUnknown
            | Self::Deadline
            | Self::ConsumerClosed
            | Self::RowTooLarge
            | Self::FrameTooLarge
            | Self::InvalidValue(_) => OperationState::OutcomeUnknown,
            _ => OperationState::Failed,
        }
    }
}

#[derive(Clone)]
enum Transport {
    Verified(transport::VerifiedTls),
    Ssh(transport::VerifiedTls, String, Arc<dyn ssh::Route>),
    Plain(std::net::SocketAddr),
    PlainSsh(Arc<dyn ssh::Route>),
}

pub struct Session {
    client: Option<Client>,
    connection: JoinHandle<Result<(), NativeError>>,
    transport: Transport,
    wire: Arc<transport::WireState>,
    /// The settle of a session retired before its close (see [`Self::retire`]). It yields
    /// whether the server answered it, which is how the session ended.
    ending: Option<JoinHandle<bool>>,
    restricted_origin: Option<administration::Identity>,
    /// Set while a read-only transaction of a Data tab read is open: an operation abandoned
    /// in it also gets a cancel request before its settle.
    pub(crate) cancel_abandoned: bool,
    /// The one host and port of a direct TLS session, used to send a stop whose
    /// receipt by the server can be confirmed.
    cancel_address: Option<Arc<CancelAddress>>,
}

/// Where a direct TLS session can be reached again: the name its certificate
/// was verified for, and the address and port it connected to.
struct CancelAddress {
    name: String,
    address: String,
    port: u16,
}

// The upstream Connection future logs unsanitized asynchronous notices at
// INFO. Drive the same I/O while discarding unsolicited notice/notify data.
async fn drive_connection<S, T>(mut connection: Connection<S, T>) -> Result<(), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    T: AsyncRead + AsyncWrite + Unpin,
{
    while let Some(message) = std::future::poll_fn(|cx| connection.poll_message(cx)).await {
        message?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionStatus {
    Idle,
    Active,
    Failed,
    Unknown,
}

impl Session {
    pub fn editor_dialect(&self) -> Result<(u32, bool, String), Error> {
        if self.client.as_ref().is_none_or(Client::is_closed) {
            return Err(Error::SessionClosed);
        }
        self.wire
            .editor_dialect()
            .ok_or(Error::MissingEditorDialect)
    }

    pub fn transaction_status(&self) -> TransactionStatus {
        if self.client.as_ref().is_none_or(Client::is_closed) {
            return TransactionStatus::Unknown;
        }
        match self.wire.transaction.load(Ordering::Acquire) {
            b'I' => TransactionStatus::Idle,
            b'T' => TransactionStatus::Active,
            b'E' => TransactionStatus::Failed,
            _ => TransactionStatus::Unknown,
        }
    }
    /// Validates the certificate chain and the target hostname using native
    /// trust roots, optionally adding a caller-supplied PEM CA certificate.
    pub async fn connect(config: Config, ca_pem: Option<&[u8]>) -> Result<Self, Error> {
        Self::open(config, ca_pem, None).await
    }

    pub async fn connect_ssh(
        config: Config,
        ca_pem: Option<&[u8]>,
        route: Arc<dyn ssh::Route>,
    ) -> Result<Self, Error> {
        Self::open(config, ca_pem, Some(route)).await
    }

    async fn open(
        mut config: Config,
        ca_pem: Option<&[u8]>,
        route: Option<Arc<dyn ssh::Route>>,
    ) -> Result<Self, Error> {
        if config.get_hosts().is_empty()
            || !config
                .get_hosts()
                .iter()
                .all(|host| matches!(host, Host::Tcp(name) if !name.is_empty()))
        {
            return Err(Error::MissingTlsHost);
        }
        let mut tls = TlsConnector::builder();
        tls.min_protocol_version(Some(Protocol::Tlsv12));
        if config.get_ssl_negotiation() == SslNegotiation::Direct {
            postgres_native_tls::set_postgresql_alpn(&mut tls);
        }
        if let Some(pem) = ca_pem {
            tls.add_root_certificate(Certificate::from_pem(pem).map_err(|_| Error::Connection)?);
        }
        let wire = Arc::new(transport::WireState::default());
        let tls = transport::VerifiedTls {
            connector: tls.build().map_err(|_| Error::Connection)?,
            wire: wire.clone(),
        };
        config.ssl_mode(SslMode::Require);
        let timeout = config
            .get_connect_timeout()
            .copied()
            .unwrap_or(Duration::from_secs(10));
        let mut cancel_address = None;
        let (client, connection, transport) = if let Some(route) = route {
            let [Host::Tcp(host)] = config.get_hosts() else {
                return Err(Error::MissingTlsHost);
            };
            let handshake = tls.handshake(host);
            let channel = route.open().map_err(|_| Error::Connection)?;
            let (client, connection) =
                tokio::time::timeout(timeout, config.connect_raw(channel.io, handshake))
                    .await
                    .map_err(|_| Error::Connection)?
                    .map_err(|e| Error::native(e, false))?;
            (
                client,
                tokio::spawn(async move {
                    let _ssh = channel.child;
                    drive_connection(connection).await
                }),
                Transport::Ssh(tls, host.clone(), route),
            )
        } else {
            let (client, connection) = tokio::time::timeout(timeout, config.connect(tls.clone()))
                .await
                .map_err(|_| Error::Connection)?
                .map_err(|e| Error::native(e, false))?;
            cancel_address = match (
                config.get_hosts(),
                config.get_ports(),
                config.get_hostaddrs(),
            ) {
                ([Host::Tcp(host)], ports, addresses)
                    if ports.len() <= 1 && addresses.len() <= 1 =>
                {
                    Some(Arc::new(CancelAddress {
                        name: host.clone(),
                        address: addresses
                            .first()
                            .map_or_else(|| host.clone(), ToString::to_string),
                        port: ports.first().copied().unwrap_or(5432),
                    }))
                }
                _ => None,
            };
            (
                client,
                tokio::spawn(drive_connection(connection)),
                Transport::Verified(tls),
            )
        };
        Ok(Self {
            client: Some(client),
            connection,
            transport,
            wire,
            ending: None,
            restricted_origin: None,
            cancel_abandoned: false,
            cancel_address,
        })
    }

    /// Open the operator-selected non-TLS transport with the same bounded
    /// protocol stream and cancellation handling as a verified session.
    pub async fn connect_plain(
        mut config: Config,
        route: Option<Arc<dyn ssh::Route>>,
    ) -> Result<Self, Error> {
        let [Host::Tcp(host)] = config.get_hosts() else {
            return Err(Error::Connection);
        };
        if host.is_empty() || !config.get_hostaddrs().is_empty() || config.get_ports().len() > 1 {
            return Err(Error::Connection);
        }
        let host = host.clone();
        let port = config.get_ports().first().copied().unwrap_or(5432);
        let deadline = config
            .get_connect_timeout()
            .copied()
            .unwrap_or(Duration::from_secs(10));
        config.ssl_mode(SslMode::Disable);
        let wire = Arc::new(transport::WireState::default());
        let (client, connection, transport) = tokio::time::timeout(deadline, async {
            if let Some(route) = route {
                let channel = route.open().map_err(|_| Error::Connection)?;
                let (client, connection) = config
                    .connect_raw(
                        transport::LimitedStream::new(channel.io, wire.clone()),
                        tokio_postgres::NoTls,
                    )
                    .await
                    .map_err(|e| Error::native(e, false))?;
                return Ok::<_, Error>((
                    client,
                    tokio::spawn(async move {
                        let _ssh = channel.child;
                        drive_connection(connection).await
                    }),
                    Transport::PlainSsh(route),
                ));
            }
            let socket = tokio::net::TcpStream::connect((host.as_str(), port))
                .await
                .map_err(|_| Error::Connection)?;
            let address = socket.peer_addr().map_err(|_| Error::Connection)?;
            let (client, connection) = config
                .connect_raw(
                    transport::LimitedStream::new(socket, wire.clone()),
                    tokio_postgres::NoTls,
                )
                .await
                .map_err(|e| Error::native(e, false))?;
            Ok((
                client,
                tokio::spawn(drive_connection(connection)),
                Transport::Plain(address),
            ))
        })
        .await
        .map_err(|_| Error::Connection)??;
        Ok(Self {
            client: Some(client),
            connection,
            transport,
            wire,
            ending: None,
            restricted_origin: None,
            cancel_abandoned: false,
            cancel_address: None,
        })
    }

    #[cfg(feature = "fixtures")]
    pub async fn connect_loopback_fixture(config: Config) -> Result<Self, Error> {
        let [Host::Tcp(name)] = config.get_hosts() else {
            return Err(Error::InvalidFixtureHost);
        };
        if !name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
            || !config.get_hostaddrs().is_empty()
            || config.get_ports().len() > 1
        {
            return Err(Error::InvalidFixtureHost);
        }
        Self::connect_plain(config, None).await
    }

    /// A cancel request for whatever statement this session is running when it reaches
    /// the server. The caller keeps waiting for that statement's own answer; a session
    /// whose answer is lost is retired by the abandoned operation.
    pub fn backend_cancel(&self) -> Option<BackendCancel> {
        let client = self.client.as_ref().filter(|client| !client.is_closed())?;
        Some(BackendCancel {
            token: client.cancel_token(),
            transport: self.transport.clone(),
        })
    }

    pub fn operation(&mut self) -> Result<Operation<'_>, Error> {
        let client = self
            .client
            .as_ref()
            .filter(|client| !client.is_closed())
            .ok_or(Error::SessionClosed)?;
        let cancel = Cancellation {
            token: client.cancel_token(),
            transport: self.transport.clone(),
            state: Arc::new(AtomicU8::new(QUEUED)),
            wakeup: Arc::new(Notify::new()),
            stop: Arc::default(),
            stop_received: Arc::default(),
            verified_address: self.cancel_address.clone(),
        };
        Ok(Operation {
            session: self,
            cancel,
            retire_on_drop: false,
            reuse_after_confirmed_read_cancel: false,
            returned: false,
            expected_relation: None,
            text_values: false,
        })
    }

    /// Bounded discoverable column names on the current connection. An absent
    /// table and a table with no readable columns yield the same result.
    pub async fn completion_columns(
        &mut self,
        schema: &str,
        table: &str,
    ) -> Result<Vec<Column>, Error> {
        let mut columns = Vec::new();
        self.operation()?.run(
            "SELECT a.attname::text,t.typname::text
             FROM pg_catalog.pg_namespace n JOIN pg_catalog.pg_class c ON c.relnamespace=n.oid
             JOIN pg_catalog.pg_attribute a ON a.attrelid=c.oid
             JOIN pg_catalog.pg_type t ON t.oid=a.atttypid
             WHERE n.nspname::text=$1 AND c.relname::text=$2 AND c.relkind IN ('r','p','v','m','f')
             AND a.attnum>0 AND NOT a.attisdropped AND pg_catalog.has_schema_privilege(n.oid,'USAGE')
             AND pg_catalog.has_column_privilege(c.oid,a.attnum,'SELECT')
             ORDER BY a.attnum LIMIT 257",
            &[&schema,&table], PageLimits::default(), |event| {
                if let Event::Page(page)=event {
                    for row in page.rows {
                        if let [datastratum_core::Value::Text(name),datastratum_core::Value::Text(native_type)] = row.as_slice() {
                            columns.push(Column{name:name.clone(),native_type:native_type.clone()});
                        }
                    }
                }
                std::future::ready(Ok(()))
            }
        ).await?;
        Ok(columns)
    }

    /// Lists visible tables/views in one schema, in deterministic keyset order.
    pub async fn relations(
        &mut self,
        schema: &str,
        after: Option<&str>,
        limit: u16,
    ) -> Result<Vec<Relation>, Error> {
        self.relations_matching(schema, after, limit, "").await
    }

    pub async fn relations_matching(
        &mut self,
        schema: &str,
        after: Option<&str>,
        limit: u16,
        search: &str,
    ) -> Result<Vec<Relation>, Error> {
        if !(1..=1000).contains(&limit) {
            return Err(Error::InvalidMetadataLimit);
        }
        let mut result = Vec::new();
        self.operation()?.run(
            "SELECT table_name::text, table_type::text FROM information_schema.tables
             WHERE table_schema::text = $1 AND pg_catalog.has_schema_privilege(table_schema::pg_catalog.text, 'USAGE')
             AND ($2::text IS NULL OR table_name::text COLLATE \"C\" > $2)
             AND strpos(lower(table_name::text), lower($4::text)) > 0
             ORDER BY table_name::text COLLATE \"C\" LIMIT $3",
            &[&schema, &after, &i64::from(limit), &search], PageLimits::default(),
            |event| {
                if let Event::Page(page) = event {
                    for row in page.rows {
                        if let [datastratum_core::Value::Text(name), datastratum_core::Value::Text(kind)] = row.as_slice() {
                            result.push(Relation { name: name.clone(), kind: kind.clone() });
                        } else {
                            return std::future::ready(Err(Error::InvalidValue("metadata".into())));
                        }
                    }
                }
                std::future::ready(Ok(()))
            },
        ).await?;
        Ok(result)
    }

    /// Stop using this session before the server answered all that was sent on it: an
    /// operation was dropped before ReadyForQuery, or a guard of a multi-statement read or
    /// write was dropped unfinished. This is the one place a session is retired.
    ///
    /// The session runs no further statement. A task settles it within [`ROLLBACK_WAIT`]:
    /// it reads and discards the rest of every reply to ReadyForQuery (tokio-postgres keeps
    /// reading the replies of dropped requests; a protocol Sync, which runs no SQL, marks
    /// the end of them), sends `ROLLBACK` if the status is then `T` or `E`, never `COMMIT`,
    /// and then Terminate. If the transport refused an oversized frame meanwhile, its own
    /// drain does the same and its outcome is used. [`Self::close`] reports from the
    /// settle: confirmed only if the server answered within the bound.
    ///
    /// `cancel` also asks the server to cancel the statement first. Only an abandoned read
    /// inside a read-only transaction asks for it here; a Stop or a close sends its own
    /// cancel, and a writer never gets one it did not send itself.
    pub(crate) fn settle(&mut self, cancel: bool) {
        let Some(client) = self.client.take() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            drop(client);
            self.connection.abort();
            return;
        };
        let cancel = cancel.then(|| BackendCancel {
            token: client.cancel_token(),
            transport: self.transport.clone(),
        });
        let wire = self.wire.clone();
        let connection = self.connection.abort_handle();
        self.ending = Some(runtime.spawn(async move {
            let answered = tokio::time::timeout(ROLLBACK_WAIT, async {
                if let Some(cancel) = &cancel {
                    cancel.request().await.ok()?;
                }
                client.check_connection().await.ok()?;
                if wire.transaction.load(Ordering::Acquire) != b'I' {
                    match client.batch_execute("ROLLBACK").await {
                        Ok(()) => {}
                        // The server acts on one cancel request once. A cancel that found
                        // the abandoned statement already finished can land on this
                        // ROLLBACK instead; it is spent then, so ROLLBACK is sent once more,
                        // within the same bound. A second failure stays unanswered.
                        Err(error)
                            if error.code()
                                == Some(&tokio_postgres::error::SqlState::QUERY_CANCELED) =>
                        {
                            client.batch_execute("ROLLBACK").await.ok()?;
                        }
                        Err(_) => return None,
                    }
                }
                (wire.transaction.load(Ordering::Acquire) == b'I').then_some(())
            })
            .await
            .is_ok_and(|answered| answered.is_some());
            // Dropping the last client sends Terminate.
            drop(client);
            if answered {
                return true;
            }
            let drained = wire.drained.lock().expect("drain outcome").take();
            if let Some(drained) = drained
                && matches!(
                    tokio::time::timeout(ROLLBACK_WAIT, drained).await,
                    Ok(Ok(true))
                )
            {
                return true;
            }
            if wire.server_ended.load(Ordering::Acquire) {
                return true;
            }
            connection.abort();
            false
        }));
    }

    /// Retire this session with a settle and no cancel request. Retiring a session that
    /// is already retired changes nothing.
    pub fn retire(&mut self) {
        self.settle(false);
    }

    // ErrorResponse can arrive in a separate packet before ReadyForQuery.
    // A protocol Sync observes the finished transaction without executing SQL.
    async fn settle_error(&self, error: &Error) -> bool {
        if !matches!(error, Error::Database { .. }) {
            return true;
        }
        let Some(client) = &self.client else {
            return false;
        };
        matches!(
            tokio::time::timeout(Duration::from_secs(2), client.check_connection()).await,
            Ok(Ok(()))
        )
    }

    fn error(&self, error: NativeError, dispatched: bool) -> Error {
        // The server ended this backend itself (administrator command, crash shutdown,
        // dropped database) and said so to the statement that was running. Any transaction
        // ended with it. A user's RAISE of the same SQLSTATE is not FATAL and does not count.
        if let Some(db) = error.as_db_error()
            && matches!(db.code().code(), "57P01" | "57P02" | "57P04")
            && matches!(
                db.parsed_severity(),
                Some(
                    tokio_postgres::error::Severity::Fatal | tokio_postgres::error::Severity::Panic
                )
            )
        {
            self.wire.server_ended.store(true, Ordering::Release);
        }
        if self.wire.exceeded.load(Ordering::Acquire) {
            Error::FrameTooLarge
        } else {
            Error::native(error, dispatched)
        }
    }

    /// Close the session. Writing Terminate is local and gets no answer, so the close
    /// first makes one round trip within [`ROLLBACK_WAIT`]: `ROLLBACK` for a session that
    /// may hold a transaction, and a protocol Sync, which runs no SQL, for one that does
    /// not. Only that answer confirms the close. `COMMIT` is never sent.
    ///
    /// Without it the close fails: [`Error::RollbackUnconfirmed`] when a transaction may be
    /// open, [`Error::EndUnconfirmed`] otherwise. Nothing more is sent on such a session,
    /// so a transaction that was open and idle will not be committed: it stays open on
    /// the server, holding its locks, until the server notices the disconnect. Session
    /// state such as advisory locks or temporary tables lives on as long. A statement that
    /// was already sent, `COMMIT` included, may have completed; its own outcome is unknown.
    ///
    /// A session retired earlier (see [`Self::retire`]) is reported from its settle: it is
    /// confirmed only if, within [`ROLLBACK_WAIT`], the server answered the settle's Sync
    /// and then, with a transaction open, its `ROLLBACK`; or, after an oversized frame was
    /// refused, the transport's drain read a ReadyForQuery with none open; or the server
    /// had reported a FATAL end to a running statement. A settle with no such answer is
    /// unconfirmed. The settle runs on the wire only while the session lives: dropping a
    /// session instead of closing it aborts its connection.
    pub async fn close(mut self) -> Result<(), Error> {
        let Some(client) = self.client.take() else {
            let settled = match self.ending.take() {
                Some(ending) => ending.await.unwrap_or(false),
                // Retired with no runtime to settle it: only a FATAL end the server
                // reported to a running statement settles it.
                None => self.wire.server_ended.load(Ordering::Acquire),
            };
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut self.connection).await;
            self.connection.abort();
            if settled {
                return Ok(());
            }
            return Err(if self.wire.transaction.load(Ordering::Acquire) == b'I' {
                Error::EndUnconfirmed
            } else {
                Error::RollbackUnconfirmed
            });
        };
        let open = self.wire.transaction.load(Ordering::Acquire) != b'I';
        let answered = client.is_closed()
            || matches!(
                tokio::time::timeout(ROLLBACK_WAIT, async {
                    if open {
                        client.batch_execute("ROLLBACK").await
                    } else {
                        client.check_connection().await
                    }
                })
                .await,
                Ok(Ok(()))
            );
        drop(client);
        if !answered {
            // Let Terminate leave if the route allows, then stop waiting on it.
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut self.connection).await;
            self.connection.abort();
            return Err(if open {
                Error::RollbackUnconfirmed
            } else {
                Error::EndUnconfirmed
            });
        }
        let result = tokio::time::timeout(Duration::from_secs(5), &mut self.connection).await;
        match result {
            Ok(Ok(Ok(()))) => Ok(()),
            _ => Err(Error::Connection),
        }
    }
}

/// How long closing a session waits for the server to confirm a ROLLBACK.
pub const ROLLBACK_WAIT: Duration = Duration::from_secs(2);

impl Drop for Session {
    fn drop(&mut self) {
        self.connection.abort();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Relation {
    pub name: String,
    pub kind: String,
}

const QUEUED: u8 = 0;
const RUNNING: u8 = 1;
const PREVENTED: u8 = 2;
const REQUESTED: u8 = 3;
const TERMINAL: u8 = 4;
const PREPARING: u8 = 5;
const DELIVERING: u8 = 6;
const DELIVERY_STOPPED: u8 = 7;

#[derive(Clone)]
pub struct Cancellation {
    token: CancelToken,
    transport: Transport,
    state: Arc<AtomicU8>,
    wakeup: Arc<Notify>,
    /// Set by [`Cancellation::request_stop`]. The server's acknowledgement of
    /// that interrupt proves it was consumed, so the session stays usable.
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// Set once the server closed the connection that carried the stop: it has
    /// then signalled the backend, so the interrupt can no longer reach a
    /// statement sent after this one finished.
    stop_received: Arc<std::sync::atomic::AtomicBool>,
    /// The one host and port of a TLS session, to reach it again for a stop.
    verified_address: Option<Arc<CancelAddress>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CancelDispatch {
    Prevented,
    Requested,
    AlreadyRequested,
    Inactive,
    ServerCompleted,
}

impl Cancellation {
    /// Ask the server to stop a running statement whose remaining rows the
    /// caller no longer needs, while the caller keeps reading what the server
    /// already sent. Unlike [`Self::request`], a consumer that is still
    /// accepting pages is not woken with an unknown outcome: the statement ends
    /// with the server's own cancellation error, or with its normal completion
    /// if it finished first. In that second case the session stays usable only
    /// when this call returned `Requested`: the server then closed the cancel
    /// connection, so it had already signalled the backend, and PostgreSQL
    /// ignores an interrupt that reaches a backend waiting for its next
    /// command. Otherwise the session is retired, because the interrupt could
    /// reach a later statement.
    pub async fn request_stop(&self) -> Result<CancelDispatch, Error> {
        self.stop.store(true, Ordering::Release);
        match self
            .state
            .compare_exchange(RUNNING, REQUESTED, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => {
                if cancel_backend_received(
                    &self.token,
                    &self.transport,
                    self.verified_address.as_deref(),
                )
                .await?
                {
                    self.stop_received.store(true, Ordering::Release);
                }
                Ok(CancelDispatch::Requested)
            }
            Err(REQUESTED) => Ok(CancelDispatch::AlreadyRequested),
            Err(DELIVERING | DELIVERY_STOPPED) => Ok(CancelDispatch::ServerCompleted),
            Err(_) => Ok(CancelDispatch::Inactive),
        }
    }

    pub async fn request(&self) -> Result<CancelDispatch, Error> {
        let result = self
            .state
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| match state {
                QUEUED | PREPARING => Some(PREVENTED),
                RUNNING => Some(REQUESTED),
                DELIVERING => Some(DELIVERY_STOPPED),
                _ => None,
            });
        match result {
            Ok(QUEUED) => {
                self.wakeup.notify_one();
                return Ok(CancelDispatch::Prevented);
            }
            Err(PREVENTED) => return Ok(CancelDispatch::Prevented),
            Ok(PREPARING) => self.wakeup.notify_one(),
            Ok(DELIVERING) => {
                self.wakeup.notify_one();
                return Ok(CancelDispatch::ServerCompleted);
            }
            Err(DELIVERY_STOPPED) => return Ok(CancelDispatch::ServerCompleted),
            Err(REQUESTED) => return Ok(CancelDispatch::AlreadyRequested),
            Ok(RUNNING) => self.wakeup.notify_one(),
            _ => return Ok(CancelDispatch::Inactive),
        }
        cancel_backend(&self.token, &self.transport).await?;
        Ok(if result == Ok(PREPARING) {
            CancelDispatch::Prevented
        } else {
            CancelDispatch::Requested
        })
    }
}

#[derive(Clone)]
pub struct BackendCancel {
    token: CancelToken,
    transport: Transport,
}

impl BackendCancel {
    pub async fn request(&self) -> Result<(), Error> {
        cancel_backend(&self.token, &self.transport).await
    }
}

async fn cancel_backend(token: &CancelToken, transport: &Transport) -> Result<(), Error> {
    tokio::time::timeout(Duration::from_secs(5), async {
        match transport {
            Transport::Ssh(tls, host, route) => {
                let handshake = tls.handshake(host);
                let channel = route.open().map_err(|_| Error::OutcomeUnknown)?;
                ssh::cancel(channel, token, handshake).await
            }
            Transport::Verified(tls) => token
                .cancel_query(tls.clone())
                .await
                .map_err(|_| Error::OutcomeUnknown),
            Transport::PlainSsh(route) => {
                let channel = route.open().map_err(|_| Error::OutcomeUnknown)?;
                ssh::cancel(channel, token, tokio_postgres::NoTls).await
            }
            Transport::Plain(address) => {
                let socket = tokio::net::TcpStream::connect(address)
                    .await
                    .map_err(|_| Error::OutcomeUnknown)?;
                token
                    .cancel_query_raw(socket, tokio_postgres::NoTls)
                    .await
                    .map_err(|_| Error::OutcomeUnknown)
            }
        }
    })
    .await
    .map_err(|_| Error::OutcomeUnknown)?
}

/// Send a cancel request and wait until the server closes its connection.
/// PostgreSQL signals the backend before it closes that connection, so a
/// `true` answer means the interrupt is already with the backend. `false`
/// means the request was sent on a route that cannot show this.
async fn cancel_backend_received(
    token: &CancelToken,
    transport: &Transport,
    verified_address: Option<&CancelAddress>,
) -> Result<bool, Error> {
    let tls = match (transport, verified_address) {
        // The SSH routes already wait for the server to close the channel.
        (Transport::Ssh(..) | Transport::PlainSsh(_), _) => {
            return cancel_backend(token, transport).await.map(|()| true);
        }
        (Transport::Verified(tls), Some(target)) => Some(tls.handshake(&target.name)),
        (Transport::Plain(_), _) => None,
        (Transport::Verified(_), None) => {
            return cancel_backend(token, transport).await.map(|()| false);
        }
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        let socket = match (transport, verified_address) {
            (Transport::Plain(address), _) => tokio::net::TcpStream::connect(address).await,
            (_, Some(target)) => {
                tokio::net::TcpStream::connect((target.address.as_str(), target.port)).await
            }
            _ => return Err(Error::OutcomeUnknown),
        }
        .map_err(|_| Error::OutcomeUnknown)?;
        let (read, write) = tokio::io::split(socket);
        let read = Arc::new(std::sync::Mutex::new(read));
        let stream = tokio::io::join(SharedRead(read.clone()), write);
        match tls {
            Some(handshake) => token.cancel_query_raw(stream, handshake).await,
            None => token.cancel_query_raw(stream, tokio_postgres::NoTls).await,
        }
        .map_err(|_| Error::OutcomeUnknown)?;
        tokio::io::copy(&mut SharedRead(read), &mut tokio::io::sink())
            .await
            .map_err(|_| Error::OutcomeUnknown)?;
        Ok(true)
    })
    .await
    .map_err(|_| Error::OutcomeUnknown)?
}

/// The read half of a cancel connection, kept to read the server's close
/// after the request has consumed the stream.
struct SharedRead<R>(Arc<std::sync::Mutex<R>>);

impl<R: AsyncRead + Unpin> AsyncRead for SharedRead<R> {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let mut read = self.0.lock().expect("cancel connection");
        std::pin::Pin::new(&mut *read).poll_read(cx, buf)
    }
}

fn acknowledged_user_cancel(error: &NativeError) -> bool {
    error.as_db_error().is_some_and(|db| {
        db.code().code() == "57014"
            && db.routine() == Some("ProcessInterrupts")
            && db.message() == "canceling statement due to user request"
    })
}

pub enum Event {
    Columns(Vec<Column>),
    Page(ResultPage),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Completion {
    /// The server-reported number of inserted, updated, deleted, or merged rows.
    /// Other command-specific counts remain available in `command_tag`.
    pub affected_rows: Option<u64>,
    pub returned_rows: u64,
    pub command_tag: Option<String>,
    pub transaction: TransactionStatus,
}

pub struct Operation<'s> {
    session: &'s mut Session,
    cancel: Cancellation,
    retire_on_drop: bool,
    reuse_after_confirmed_read_cancel: bool,
    /// Whether the operation returned. One dropped before that was abandoned.
    returned: bool,
    expected_relation: Option<(u32, usize, u32)>,
    text_values: bool,
}

impl Operation<'_> {
    /// A read-only count can reuse its session after the backend explicitly
    /// acknowledges the interrupt and the caller waits for the cancel send.
    pub(crate) fn recover_confirmed_read_cancel(mut self) -> Self {
        self.reuse_after_confirmed_read_cancel = true;
        self
    }

    /// A direct range-table column authenticates the prepared origin. A
    /// constant NULL of its composite type makes a substituted relation an
    /// incompatible result type if PostgreSQL reparses the prepared statement.
    pub(crate) fn expect_relation(mut self, oid: u32, marker: usize, row_type: u32) -> Self {
        self.expected_relation = Some((oid, marker, row_type));
        self
    }

    /// Refuse before dispatch a result with columns that would only be kept
    /// as native binary payloads, for consumers that write text.
    pub fn require_text_values(mut self) -> Self {
        self.text_values = true;
        self
    }

    pub fn cancellation(&self) -> Cancellation {
        self.cancel.clone()
    }

    pub async fn run<F, Fut>(
        self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
        limits: PageLimits,
        sink: F,
    ) -> Result<Completion, Error>
    where
        F: FnMut(Event) -> Fut,
        Fut: Future<Output = Result<(), Error>>,
    {
        self.run_with_deadline(sql, params, limits, Duration::from_secs(120), sink)
            .await
    }

    /// Run with an optional time limit. `None` waits for as long as the
    /// statement runs; the caller's [`Cancellation`] can still stop it.
    pub async fn run_within<F, Fut>(
        self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
        limits: PageLimits,
        limit: Option<Duration>,
        sink: F,
    ) -> Result<Completion, Error>
    where
        F: FnMut(Event) -> Fut,
        Fut: Future<Output = Result<(), Error>>,
    {
        match limit {
            Some(deadline) => {
                self.run_with_deadline(sql, params, limits, deadline, sink)
                    .await
            }
            None => self.execute(sql, params, limits, sink).await,
        }
    }

    /// At expiry, request native cancellation and allow a short interval for
    /// a definitive response. A dropped request never implies a rolled-back write.
    pub async fn run_with_deadline<F, Fut>(
        self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
        limits: PageLimits,
        deadline: Duration,
        sink: F,
    ) -> Result<Completion, Error>
    where
        F: FnMut(Event) -> Fut,
        Fut: Future<Output = Result<(), Error>>,
    {
        let cancel = self.cancellation();
        let mut execution = std::pin::pin!(self.execute(sql, params, limits, sink));
        if let Ok(result) = tokio::time::timeout(deadline, &mut execution).await {
            return result;
        }
        if cancel.request().await? == CancelDispatch::Prevented {
            return Err(Error::CancelledBeforeDispatch);
        }
        tokio::time::timeout(Duration::from_secs(2), &mut execution)
            .await
            .map_err(|_| Error::Deadline)?
    }

    async fn execute<F, Fut>(
        mut self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
        limits: PageLimits,
        sink: F,
    ) -> Result<Completion, Error>
    where
        F: FnMut(Event) -> Fut,
        Fut: Future<Output = Result<(), Error>>,
    {
        let result = self.execute_answered(sql, params, limits, sink).await;
        self.returned = true;
        result
    }

    async fn execute_answered<F, Fut>(
        &mut self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
        limits: PageLimits,
        mut sink: F,
    ) -> Result<Completion, Error>
    where
        F: FnMut(Event) -> Fut,
        Fut: Future<Output = Result<(), Error>>,
    {
        if self
            .cancel
            .state
            .compare_exchange(QUEUED, PREPARING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(Error::CancelledBeforeDispatch);
        }
        self.retire_on_drop = true;
        let client = self.session.client.as_ref().ok_or(Error::SessionClosed)?;
        // Parse/Describe can itself wait on a relation lock. Wake immediately
        // and discard the physical connection if its protocol is still busy.
        let statement = tokio::select! {
            biased;
            _ = self.cancel.wakeup.notified() => return Err(Error::CancelledBeforeDispatch),
            result = client.prepare(sql) => result.map_err(|err| self.session.error(err, false)),
        };
        if self
            .cancel
            .state
            .compare_exchange(PREPARING, QUEUED, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(Error::CancelledBeforeDispatch);
        }
        let statement = match statement {
            Ok(statement) => statement,
            Err(error) => {
                self.retire_on_drop = error.operation_state() == OperationState::OutcomeUnknown
                    || !self.session.settle_error(&error).await;
                return Err(error);
            }
        };
        self.retire_on_drop = false;
        if let Some((oid, marker, row_type)) = self.expected_relation
            && (statement.columns().first().and_then(|c| c.table_oid()) != Some(oid)
                || statement.columns().get(marker).map(|c| c.type_().oid()) != Some(row_type))
        {
            return Err(Error::ResultShapeChanged);
        }
        if statement.params().len() != params.len() {
            return Err(Error::ParameterCount);
        }
        if self.text_values
            && let Some(columns) = value::binary_columns(
                statement
                    .columns()
                    .iter()
                    .map(|column| (column.name(), column.type_())),
            )
        {
            return Err(Error::NoTextForm(columns));
        }
        let columns = statement
            .columns()
            .iter()
            .map(|col| Column {
                name: col.name().to_owned(),
                native_type: value::type_name(col.type_()),
            })
            .collect();
        tokio::select! {
            biased;
            _ = self.cancel.wakeup.notified() => return Err(Error::CancelledBeforeDispatch),
            result = sink(Event::Columns(columns)) => result.map_err(|_| Error::ConsumerClosedBeforeDispatch)?,
        }
        if self
            .cancel
            .state
            .compare_exchange(QUEUED, RUNNING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(Error::CancelledBeforeDispatch);
        }
        self.retire_on_drop = true;
        self.session
            .wire
            .command
            .lock()
            .expect("command tag")
            .take();
        let prior_transaction = self.session.wire.transaction.swap(0, Ordering::AcqRel);
        let mut acknowledged_cancel = false;
        let result: Result<(Completion, Option<ResultPage>), Error> = async {
            let mut native_error = |error| {
                acknowledged_cancel = (self.reuse_after_confirmed_read_cancel
                    || self.cancel.stop.load(Ordering::Acquire))
                    && acknowledged_user_cancel(&error);
                self.session.error(error, true)
            };
            let stream = client
                .query_raw(&statement, params.iter().copied())
                .await
                .map_err(&mut native_error)?;
            futures_util::pin_mut!(stream);
            let mut page = page::Builder::new(limits);
            let mut returned_rows = 0;
            while let Some(row) = stream
                .as_mut()
                .try_next()
                .await
                .map_err(&mut native_error)?
            {
                let (values, size) = value::decode_row(&row, limits.max_bytes())?;
                if page.needs_flush(size)? || page.full() {
                    tokio::select! {
                        biased;
                        _ = self.cancel.wakeup.notified() => return Err(Error::OutcomeUnknown),
                        result = sink(Event::Page(page.take())) => result.map_err(|_| Error::ConsumerClosed)?,
                    }
                }
                page.push(values, size);
                returned_rows += 1;
            }
            let final_page = (!page.is_empty()).then(|| page.take());
            let command_tag = self.session.wire.command.lock().expect("command tag").take();
            let transaction = self.session.transaction_status();
            Ok((Completion {
                affected_rows: command_tag.as_deref().and_then(affected_rows),
                returned_rows,
                command_tag, transaction,
            }, final_page))
        }
        .await;
        let (completion, final_page) = match result {
            Ok(result) => result,
            Err(error) => {
                if matches!(error, Error::ParameterType) {
                    let _ = self.session.wire.transaction.compare_exchange(
                        0,
                        prior_transaction,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
                self.retire_on_drop = error.operation_state() == OperationState::OutcomeUnknown
                    || !self.session.settle_error(&error).await;
                if acknowledged_cancel && !self.retire_on_drop {
                    let _ = self.cancel.state.compare_exchange(
                        REQUESTED,
                        TERMINAL,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
                return Err(error);
            }
        };
        // ReadyForQuery has been consumed. Local delivery has its own outcome
        // and cannot revoke a committed write or implicitly end an open transaction.
        if self.cancel.state.swap(DELIVERING, Ordering::AcqRel) == REQUESTED
            && !self.cancel.stop_received.load(Ordering::Acquire)
        {
            self.session.retire();
        }
        self.retire_on_drop = false;
        if completion.command_tag.as_deref() == Some("ROLLBACK") && !explicit_rollback(sql) {
            return Err(Error::TransactionRolledBack {
                transaction: completion.transaction,
            });
        }
        if let Some(page) = final_page {
            let acknowledged_rows = completion.returned_rows - page.rows.len() as u64;
            let delivered = tokio::select! {
                biased;
                _ = self.cancel.wakeup.notified() => false,
                result = sink(Event::Page(page)) => result.is_ok(),
            };
            if !delivered {
                return Err(Error::Delivery {
                    completion,
                    acknowledged_rows,
                });
            }
        }
        Ok(completion)
    }
}

// PostgreSQL also reports counts for selection, copying, and cursor movement.
// Only these four CommandComplete tags describe changed rows.
fn affected_rows(tag: &str) -> Option<u64> {
    let (command, fields) = tag.split_once(' ')?;
    let count = match command {
        "INSERT" => {
            let (oid, count) = fields.split_once(' ')?;
            oid.parse::<u32>().ok()?;
            count
        }
        "UPDATE" | "DELETE" | "MERGE" => fields,
        _ => return None,
    };
    count.parse().ok()
}

// The server's ROLLBACK tag is authoritative. Distinguish an intentional
// ROLLBACK/ABORT from COMMIT or END on an already-failed transaction. This
// lexical check is used exclusively after execution, never to authorize SQL.
fn explicit_rollback(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        match bytes[pos] {
            b';' => pos += 1,
            byte if byte.is_ascii_whitespace() => pos += 1,
            b'-' if bytes[pos..].starts_with(b"--") => {
                pos += bytes[pos..]
                    .iter()
                    .position(|b| matches!(b, b'\n' | b'\r'))
                    .unwrap_or(bytes.len() - pos);
            }
            b'/' if bytes[pos..].starts_with(b"/*") => {
                pos += 2;
                let mut depth = 1_usize;
                while depth > 0 && pos < bytes.len() {
                    if bytes[pos..].starts_with(b"/*") {
                        depth += 1;
                        pos += 2;
                    } else if bytes[pos..].starts_with(b"*/") {
                        depth -= 1;
                        pos += 2;
                    } else {
                        pos += 1;
                    }
                }
            }
            _ => break,
        }
    }
    let end = pos
        + bytes[pos..]
            .iter()
            .take_while(|b| b.is_ascii_alphabetic())
            .count();
    bytes[pos..end].eq_ignore_ascii_case(b"ROLLBACK")
        || bytes[pos..end].eq_ignore_ascii_case(b"ABORT")
}

impl Drop for Operation<'_> {
    fn drop(&mut self) {
        // PostgreSQL cancellation addresses a backend PID, not a statement.
        // Retire this physical session if a cancel raced completion. A delayed
        // cancel packet can then never hit a subsequent editor statement.
        let previous = self.cancel.state.swap(TERMINAL, Ordering::AcqRel);
        if self.retire_on_drop {
            // Abandoned, not answered: a Data tab read in a read-only transaction also
            // asks the server to cancel it. A Stop, a deadline and a close have already
            // sent their own cancel; a local refusal of a result sends none.
            let cancel = !self.returned && self.session.cancel_abandoned;
            self.session.settle(cancel);
        } else if previous == REQUESTED && !self.cancel.stop_received.load(Ordering::Acquire) {
            self.session.retire();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::affected_rows;

    #[test]
    fn command_tags_distinguish_changed_rows_from_other_counts() {
        for (tag, expected) in [
            ("INSERT 0 2", Some(2)),
            ("UPDATE 0", Some(0)),
            ("DELETE 1", Some(1)),
            ("MERGE 4294967296", Some(4_294_967_296)),
            ("SELECT 4", None),
            ("MOVE 7", None),
            ("FETCH 3", None),
            ("COPY 8", None),
            ("BEGIN", None),
            ("CREATE TABLE", None),
            ("INSERT 0", None),
            ("UPDATE invalid", None),
        ] {
            assert_eq!(affected_rows(tag), expected, "{tag}");
        }
    }
}
