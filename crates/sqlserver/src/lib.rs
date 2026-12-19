//! One verified TDS connection per editor. No reconnect or write replay.
mod catalog;
mod diagram_schema;
mod environment;
mod format;
pub mod grid;
mod net;
mod read;
mod script;
mod types;

pub use catalog::{CatalogColumn, CatalogDatabase, CatalogObject, CatalogServer, Objects};
pub use format::format_sql;
use net::{Budget, TransportProbe, Wire};
pub use read::{Batch, DEFAULT_PAGE_SIZE, Execution, Limits, ResultSet, RetainedBatch, SetSummary};
pub use script::{batches, scoped_sql};
use serde::Serialize;
use std::{fmt, future::Future, path::Path, time::Duration};
use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio::{net::TcpStream, sync::watch, time::timeout};
use zeroize::Zeroize;

const RESPONSE_LIMIT: usize = 16 * 1024 * 1024;
const EDITOR_RESPONSE_LIMIT: usize = 2 * 1024 * 1024 * 1024;
const PROBE_LIMIT: usize = 1024 * 1024;
/// The client's own stall timeout drops the connection without Attention when
/// the server sends nothing for this long. It is the check that data is still
/// flowing for exports and unlimited editor runs, which have no total
/// deadline. Keep it beyond the fixed catalog deadline, so that deadline or a
/// cancel sends Attention and settles the session first.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);
/// Catalog, diagram and other bounded reads.
const COMPACT_DEADLINE: Duration = Duration::from_secs(30);
type Tds = Client<Wire>;

fn client_config() -> Config {
    let mut config = Config::new();
    config.command_timeout(Some(COMMAND_TIMEOUT));
    config
}

pub struct Connect {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: String,
    /// Additional trusted PEM certificate authority. Host verification stays enabled.
    pub ca_pem: Option<Vec<u8>>,
}

impl Drop for Connect {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerIdentity")]
pub struct Identity {
    pub spid: i32,
    pub database: String,
    pub login: String,
    pub database_user: String,
    pub version: String,
    pub edition: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(rename = "SqlServerTransaction")]
pub struct Transaction {
    pub depth: i32,
    pub state: i32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "SqlServerErrorKind")]
pub enum Kind {
    Invalid,
    Connection,
    Tls,
    Server,
    TargetChanged,
    Closed,
    Busy,
    Limit,
    UnsupportedType,
    MoneyProjectionRequired,
    Cancelled,
    TimedOut,
    OutcomeUnknown,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerNativeError")]
pub struct Error {
    pub kind: Kind,
    pub number: Option<u32>,
    pub state: Option<u8>,
    pub severity: Option<u8>,
    pub line: Option<u32>,
    pub transaction: Option<Transaction>,
    pub connection_retired: bool,
    pub may_have_effects: bool,
    pub completed_batches: u16,
}
impl Error {
    /// The session was already in use, so this request did not send SQL.
    pub fn busy() -> Self {
        Self::new(Kind::Busy)
    }

    fn new(kind: Kind) -> Self {
        Self {
            kind,
            number: None,
            state: None,
            severity: None,
            line: None,
            transaction: None,
            connection_retired: false,
            may_have_effects: false,
            completed_batches: 0,
        }
    }
}
impl From<tiberius::error::Error> for Error {
    fn from(error: tiberius::error::Error) -> Self {
        use tiberius::error::Error as Native;
        match error {
            Native::Server(token) => Self {
                number: Some(token.code()),
                state: Some(token.state()),
                severity: Some(token.class()),
                line: Some(token.line()),
                ..Self::new(Kind::Server)
            },
            Native::Tls(_) => Self::new(Kind::Tls),
            Native::Protocol(message)
                if message == "Server does not allow the requested encryption level." =>
            {
                Self::new(Kind::Tls)
            }
            Native::Conversion(_) | Native::Encoding(_) | Native::Utf8 | Native::Utf16 => {
                Self::new(Kind::UnsupportedType)
            }
            _ => Self::new(Kind::Connection),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Catalog commands return bounded text. Use the error number rather
        // than exposing a server message that can contain SQL or row values.
        match (self.kind, self.number) {
            (Kind::Server, Some(701)) => {
                f.write_str("SQL Server could not allocate enough memory for the request")?
            }
            (Kind::Server, _) => f.write_str("SQL Server reported an error")?,
            _ => write!(f, "SQL Server {:?}", self.kind)?,
        }
        if let Some(number) = self.number {
            write!(f, " (number {number}).")?;
        }
        if self.kind == Kind::MoneyProjectionRequired {
            write!(
                f,
                ". Project money or smallmoney as decimal(19,4) to retain its exact value"
            )?;
        }
        Ok(())
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct SqlServerOpened {
    pub session_id: String,
    pub identity: Identity,
}

pub enum ExportItem {
    Columns(Vec<datastratum_core::Column>),
    Row(datastratum_core::Row),
}

#[derive(Clone, Copy)]
enum ScanMode {
    /// Catalog, diagram and other bounded reads through `execute`.
    Compact,
    /// An editor run, with the operator's time limit for this connection.
    Editor(Option<Duration>),
    /// An export has no total deadline. The client's stall timeout and the
    /// export job's Cancel remain.
    Export,
}

impl ScanMode {
    /// The wire limit and the deadline after which the driver sends Attention.
    fn limits(self) -> (usize, Option<Duration>) {
        match self {
            Self::Compact => (RESPONSE_LIMIT, Some(COMPACT_DEADLINE)),
            Self::Editor(limit) => (EDITOR_RESPONSE_LIMIT, limit),
            Self::Export => (EDITOR_RESPONSE_LIMIT, None),
        }
    }
}

pub struct Session {
    client: Option<Tds>,
    budget: Budget,
    identity: Identity,
    transaction: Transaction,
    encrypted: bool,
    /// The statement time limit for editor runs. `None` lets a batch run until
    /// it ends or is cancelled.
    time_limit: Option<Duration>,
}
impl Session {
    /// Set the statement time limit for later editor runs. `None` lets a batch
    /// run until it ends or is cancelled. Exports have no time limit.
    pub fn set_time_limit(&mut self, limit: Option<Duration>) {
        self.time_limit = limit;
    }

    pub async fn connect(input: Connect) -> Result<Self, Error> {
        Self::connect_via(input, None).await
    }
    /// Connect directly, or through one private channel from `route` to the
    /// route's single endpoint. `input.host` stays the logical server name,
    /// so TLS still verifies the database certificate, never the bastion.
    pub async fn connect_via(
        input: Connect,
        route: Option<std::sync::Arc<dyn datastratum_ssh::Route>>,
    ) -> Result<Self, Error> {
        Self::connect_saved(input, route, true).await
    }

    /// The server may require verified encryption even when the caller selects
    /// plain text. The negotiated transport is observable after login.
    pub async fn connect_saved(
        mut input: Connect,
        route: Option<std::sync::Arc<dyn datastratum_ssh::Route>>,
        require_tls: bool,
    ) -> Result<Self, Error> {
        let password = &input.password;
        if input.port == 0
            || !valid_name(&input.host, 253)
            || !valid_name(&input.database, 128)
            || !valid_name(&input.user, 128)
            || password.is_empty()
            || password.len() > 4096
            || password.contains('\0')
            || input
                .ca_pem
                .as_ref()
                .is_some_and(|pem| pem.is_empty() || pem.len() > 256 * 1024)
        {
            return Err(Error::new(Kind::Invalid));
        }
        timeout(Duration::from_secs(10), async {
            let mut config = client_config();
            config.host(&input.host);
            config.port(input.port);
            config.database(&input.database);
            config.application_name("DataStratum");
            config.encryption(if require_tls {
                EncryptionLevel::Required
            } else {
                EncryptionLevel::NotSupported
            });
            config.authentication(AuthMethod::sql_server(&input.user, password.as_str()));
            if let Some(pem) = input.ca_pem.take() {
                config.trust_cert_ca_bundle(pem);
            }
            let budget = Budget::new(PROBE_LIMIT);
            let transport = TransportProbe::default();
            let wire = match &route {
                Some(route) => Wire::new(
                    route.open().map_err(|_| Error::new(Kind::Connection))?,
                    budget.clone(),
                    transport.clone(),
                ),
                None => {
                    let tcp = TcpStream::connect((input.host.as_str(), input.port))
                        .await
                        .map_err(|_| Error::new(Kind::Connection))?;
                    tcp.set_nodelay(true)
                        .map_err(|_| Error::new(Kind::Connection))?;
                    Wire::new(tcp, budget.clone(), transport.clone())
                }
            };
            let mut client = Client::connect(config, wire).await?;
            transport.arm();
            let (identity, transaction) = observe(&mut client).await?;
            let encrypted = transport
                .encrypted()
                .ok_or_else(|| Error::new(Kind::Connection))?;
            if require_tls && !encrypted {
                return Err(Error::new(Kind::Tls));
            }
            if identity.database != input.database || transaction.depth != 0 {
                return Err(Error::new(Kind::TargetChanged));
            }
            Ok(Self {
                client: Some(client),
                budget,
                identity,
                transaction,
                encrypted,
                time_limit: None,
            })
        })
        .await
        .map_err(|_| Error::new(Kind::TimedOut))?
    }
    pub fn identity(&self) -> &Identity {
        &self.identity
    }
    pub fn encrypted(&self) -> bool {
        self.encrypted
    }
    pub async fn close(mut self) -> Result<(), Error> {
        self.shutdown().await
    }
    pub async fn shutdown(&mut self) -> Result<(), Error> {
        let Some(client) = self.client.take() else {
            return Ok(());
        };
        timeout(Duration::from_secs(2), client.close())
            .await
            .map_err(|_| Error::new(Kind::TimedOut))??;
        Ok(())
    }
    pub async fn ping(&mut self) -> Result<(), Error> {
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| Error::new(Kind::Closed))?;
        self.budget.reset(PROBE_LIMIT);
        let result = match timeout(Duration::from_secs(4), observe(client)).await {
            Ok(Ok((identity, transaction)))
                if identity == self.identity && transaction.depth == 0 =>
            {
                Ok(())
            }
            Ok(Ok(_)) => Err(Error::new(Kind::TargetChanged)),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(Error::new(Kind::TimedOut)),
        };
        if result.is_err() {
            self.client.take();
        }
        result
    }
    pub fn transaction(&self) -> Option<Transaction> {
        self.client.as_ref().map(|_| self.transaction)
    }
    pub fn is_open(&self) -> bool {
        self.client.is_some()
    }
    pub async fn execute(
        &mut self,
        sql: &str,
        limits: Limits,
        cancel: watch::Receiver<bool>,
    ) -> Result<Batch, Error> {
        limits.validate()?;
        let mut collection = read::Collection::compact(limits);
        let completed_batches = self
            .scan(sql, ScanMode::Compact, cancel, &mut collection, None)
            .await?;
        Ok(Batch {
            sets: collection.into_sets(),
            transaction: self.transaction,
            completed_batches,
        })
    }

    /// Capture rows for native editor paging using the process temporary directory.
    pub async fn execute_retained(
        &mut self,
        sql: &str,
        cancel: watch::Receiver<bool>,
    ) -> Result<RetainedBatch, Error> {
        self.execute_retained_in(sql, cancel, &std::env::temp_dir())
            .await
    }

    pub async fn execute_retained_in(
        &mut self,
        sql: &str,
        cancel: watch::Receiver<bool>,
        directory: &Path,
    ) -> Result<RetainedBatch, Error> {
        self.execute_editor(sql, cancel, directory, None).await
    }

    /// Send one batch on the existing session, streaming its first result set.
    /// The receiver can stop writing while all remaining TDS replies are drained.
    pub async fn execute_export<F>(
        &mut self,
        sql: &str,
        cancel: watch::Receiver<bool>,
        receive: impl FnMut(ExportItem) -> F + Send,
    ) -> Result<RetainedBatch, Error>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.execute_export_in(sql, cancel, &std::env::temp_dir(), receive)
            .await
    }

    pub async fn execute_export_in<F>(
        &mut self,
        sql: &str,
        cancel: watch::Receiver<bool>,
        directory: &Path,
        mut receive: impl FnMut(ExportItem) -> F + Send,
    ) -> Result<RetainedBatch, Error>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        if batches(sql)?.len() != 1 {
            return Err(Error::new(Kind::Invalid));
        }
        let mut receive =
            |item| Box::pin(receive(item)) as futures_util::future::BoxFuture<'static, ()>;
        self.execute_editor(sql, cancel, directory, Some(&mut receive))
            .await
    }

    async fn execute_editor(
        &mut self,
        sql: &str,
        cancel: watch::Receiver<bool>,
        directory: &Path,
        receive: Option<&mut read::ExportReceiver<'_>>,
    ) -> Result<RetainedBatch, Error> {
        let mut collection = read::Collection::editor(directory.to_path_buf());
        let mode = if receive.is_some() {
            ScanMode::Export
        } else {
            ScanMode::Editor(self.time_limit)
        };
        let completed_batches = self
            .scan(sql, mode, cancel, &mut collection, receive)
            .await?;
        Ok(RetainedBatch {
            sets: collection.sets,
            completed_batches,
            transaction: self.transaction,
        })
    }

    async fn scan(
        &mut self,
        sql: &str,
        mode: ScanMode,
        mut cancel: watch::Receiver<bool>,
        collection: &mut read::Collection,
        receive: Option<&mut read::ExportReceiver<'_>>,
    ) -> Result<u16, Error> {
        let batches = batches(sql)?;
        if *cancel.borrow() {
            return Err(Error::new(Kind::Cancelled));
        }
        let mut client = self.client.take().ok_or_else(|| Error {
            connection_retired: true,
            ..Error::new(Kind::Closed)
        })?;
        let (wire_limit, deadline) = mode.limits();
        self.budget.reset(wire_limit);
        let mut completed_batches = 0;
        let mut result = tokio::select! {biased;
            ()=cancel_signal(&mut cancel)=>Err(Error::new(Kind::Cancelled)),
            ()=expiry(deadline)=>Err(Error::new(Kind::TimedOut)),
            result=read::scan(&mut client,&self.identity,batches,&self.budget,&mut completed_batches,collection,receive)=>result,
        };
        let mut reusable = result
            .as_ref()
            .map_or_else(|e| e.kind == Kind::Server, |_| true);
        let interrupted =
            matches!(&result, Err(error) if matches!(error.kind, Kind::Cancelled | Kind::TimedOut));
        if interrupted {
            reusable = matches!(
                timeout(Duration::from_secs(2), client.cancel_query()).await,
                Ok(Ok(()))
            );
            if !reusable {
                result = Err(Error::new(Kind::OutcomeUnknown));
            }
        }
        if self.budget.exceeded() {
            reusable = false;
            if !matches!(&result, Err(error) if error.kind == Kind::OutcomeUnknown) {
                result = Err(Error::new(Kind::Limit));
            }
        }
        if reusable {
            self.budget.reset(PROBE_LIMIT);
            match timeout(Duration::from_secs(3), observe(&mut client)).await {
                Ok(Ok((identity, state))) if identity == self.identity => {
                    self.transaction = state;
                    self.client = Some(client);
                }
                Ok(Ok(_)) if !interrupted => {
                    result = Err(Error::new(Kind::TargetChanged));
                }
                _ if interrupted || result.is_ok() => {
                    result = Err(Error::new(Kind::OutcomeUnknown));
                }
                _ => {}
            }
        }
        result.map(|()| completed_batches).map_err(|mut err| {
            err.connection_retired = self.client.is_none();
            err.may_have_effects = true;
            err.transaction = self.transaction();
            err.completed_batches = completed_batches;
            err
        })
    }
}
async fn expiry(deadline: Option<Duration>) {
    match deadline {
        Some(deadline) => tokio::time::sleep(deadline).await,
        None => std::future::pending().await,
    }
}

async fn cancel_signal(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}
fn valid_name(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= max && !s.chars().any(char::is_control)
}
async fn observe(client: &mut Tds) -> Result<(Identity, Transaction), Error> {
    // The identity SELECT can start a statement transaction even while the session
    // is idle. Capture the user transaction state before that read begins.
    const SQL: &str = "EXEC sys.sp_executesql N'
        DECLARE @depth int=@@TRANCOUNT, @state int=XACT_STATE();
        SELECT CONVERT(int,@@SPID), CONVERT(nvarchar(128),DB_NAME()),
               CONVERT(nvarchar(128),SUSER_SNAME()), CONVERT(nvarchar(128),USER_NAME()),
               CONVERT(nvarchar(128),SERVERPROPERTY(''ProductVersion'')),
               CONVERT(nvarchar(256),SERVERPROPERTY(''Edition'')),
               @depth, @state'";
    let row = client
        .simple_query(SQL)
        .await?
        .into_row()
        .await?
        .ok_or_else(|| Error::new(Kind::Connection))?;
    let i = |n| -> Result<i32, Error> {
        row.try_get::<i32, _>(n)?
            .ok_or_else(|| Error::new(Kind::Connection))
    };
    let s = |n| -> Result<String, Error> {
        row.try_get::<&str, _>(n)?
            .filter(|s| valid_name(s, 256))
            .map(str::to_owned)
            .ok_or_else(|| Error::new(Kind::Connection))
    };
    let identity = Identity {
        spid: i(0)?,
        database: s(1)?,
        login: s(2)?,
        database_user: s(3)?,
        version: s(4)?,
        edition: s(5)?,
    };
    let transaction = Transaction {
        depth: i(6)?,
        state: i(7)?,
    };
    if identity.spid <= 0
        || !matches!(
            (transaction.depth, transaction.state),
            (0, 0) | (1.., -1 | 1)
        )
    {
        return Err(Error::new(Kind::Connection));
    }
    Ok((identity, transaction))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_guidance_preserves_the_number_and_never_overrides_uncertainty() {
        let mut error = Error::new(Kind::Server);
        error.number = Some(701);
        assert_eq!(
            error.to_string(),
            "SQL Server could not allocate enough memory for the request (number 701)."
        );
        error.kind = Kind::OutcomeUnknown;
        assert!(!error.to_string().contains("memory"));
        error.kind = Kind::Server;
        error.number = Some(50000);
        assert_eq!(
            error.to_string(),
            "SQL Server reported an error (number 50000)."
        );
    }

    #[test]
    fn client_stall_timeout_outlasts_the_fixed_deadlines() {
        let stall = client_config().get_command_timeout().unwrap();
        assert!(stall > COMPACT_DEADLINE && stall > grid::READ_TIMEOUT);
        assert!(ScanMode::Compact.limits().1 < Some(stall));
        // Editor runs follow the operator's limit, and exports have none: the
        // stall timeout is their check that data is still flowing.
        assert_eq!(ScanMode::Editor(None).limits().1, None);
        assert_eq!(
            ScanMode::Editor(Some(Duration::from_secs(5))).limits().1,
            Some(Duration::from_secs(5))
        );
        assert_eq!(ScanMode::Export.limits().1, None);
    }

    #[test]
    fn catalog_and_diagram_reads_keep_a_thirty_second_deadline() {
        // `catalog_rows` and the diagram schema statements run through
        // `execute`, which scans in compact mode.
        assert_eq!(ScanMode::Compact.limits().1, Some(Duration::from_secs(30)));
        assert_eq!(ScanMode::Compact.limits().1, Some(grid::READ_TIMEOUT));
    }
}
