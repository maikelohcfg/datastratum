//! One verified TDS connection per editor. No reconnect or write replay.
mod catalog;
mod environment;
mod format;
mod net;
mod read;
mod script;
mod types;

pub use catalog::{CatalogColumn, CatalogObject, Objects};
pub use format::format_sql;
use net::{Budget, Wire};
pub use read::{Batch, Limits, ResultSet};
pub use script::{batches, scoped_sql};
use serde::Serialize;
use std::{fmt, time::Duration};
use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio::{net::TcpStream, sync::watch, time::timeout};
use zeroize::Zeroize;

const RESPONSE_LIMIT: usize = 16 * 1024 * 1024;
const PROBE_LIMIT: usize = 1024 * 1024;
type Tds = Client<Wire>;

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
            Native::Conversion(_) | Native::Encoding(_) | Native::Utf8 | Native::Utf16 => {
                Self::new(Kind::UnsupportedType)
            }
            _ => Self::new(Kind::Connection),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SQL Server {:?}", self.kind)?;
        if let Some(number) = self.number {
            write!(f, " (number {number})")?;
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

pub struct Session {
    client: Option<Tds>,
    budget: Budget,
    identity: Identity,
    transaction: Transaction,
}
impl Session {
    pub async fn connect(input: Connect) -> Result<Self, Error> {
        Self::connect_via(input, None).await
    }
    /// Connect directly, or through one private channel from `route` to the
    /// route's single endpoint. `input.host` stays the logical server name,
    /// so TLS still verifies the database certificate, never the bastion.
    pub async fn connect_via(
        mut input: Connect,
        route: Option<std::sync::Arc<dyn datastratum_ssh::Route>>,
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
            let mut config = Config::new();
            config.host(&input.host);
            config.port(input.port);
            config.database(&input.database);
            config.application_name("DataStratum");
            config.encryption(EncryptionLevel::Required);
            config.authentication(AuthMethod::sql_server(&input.user, password.as_str()));
            if let Some(pem) = input.ca_pem.take() {
                config.trust_cert_ca_bundle(pem);
            }
            let budget = Budget::new(PROBE_LIMIT);
            let wire = match &route {
                Some(route) => Wire::new(
                    route.open().map_err(|_| Error::new(Kind::Connection))?,
                    budget.clone(),
                ),
                None => {
                    let tcp = TcpStream::connect((input.host.as_str(), input.port))
                        .await
                        .map_err(|_| Error::new(Kind::Connection))?;
                    tcp.set_nodelay(true)
                        .map_err(|_| Error::new(Kind::Connection))?;
                    Wire::new(tcp, budget.clone())
                }
            };
            let mut client = Client::connect(config, wire).await?;
            let (identity, transaction) = observe(&mut client).await?;
            if identity.database != input.database || transaction.depth != 0 {
                return Err(Error::new(Kind::TargetChanged));
            }
            Ok(Self {
                client: Some(client),
                budget,
                identity,
                transaction,
            })
        })
        .await
        .map_err(|_| Error::new(Kind::TimedOut))?
    }
    pub fn identity(&self) -> &Identity {
        &self.identity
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
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Batch, Error> {
        let batches = batches(sql)?;
        limits.validate()?;
        if *cancel.borrow() {
            return Err(Error::new(Kind::Cancelled));
        }
        let mut client = self.client.take().ok_or_else(|| Error {
            connection_retired: true,
            ..Error::new(Kind::Closed)
        })?;
        self.budget.reset(RESPONSE_LIMIT);
        let mut completed_batches = 0;
        let mut result = tokio::select! {biased;
            ()=cancel_signal(&mut cancel)=>Err(Error::new(Kind::Cancelled)),
            ()=tokio::time::sleep(Duration::from_secs(30))=>Err(Error::new(Kind::TimedOut)),
            result=read::collect(&mut client,&self.identity,batches,limits,&mut completed_batches)=>result,
        };
        let mut reusable = result
            .as_ref()
            .map_or_else(|e| e.kind == Kind::Server, |_| true);
        if let Err(error) = &result
            && matches!(error.kind, Kind::Cancelled | Kind::TimedOut)
        {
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
            result = Err(Error::new(Kind::Limit));
        }
        if reusable {
            self.budget.reset(PROBE_LIMIT);
            match timeout(Duration::from_secs(3), observe(&mut client)).await {
                Ok(Ok((identity, state))) if identity == self.identity => {
                    self.transaction = state;
                    self.client = Some(client);
                }
                Ok(Ok(_)) => {
                    result = Err(Error::new(Kind::TargetChanged));
                }
                _ => {
                    if result.is_ok() {
                        result = Err(Error::new(Kind::OutcomeUnknown));
                    }
                }
            }
        }
        result
            .map(|sets| Batch {
                sets,
                transaction: self.transaction,
                completed_batches,
            })
            .map_err(|mut err| {
                err.connection_retired = self.client.is_none();
                err.may_have_effects = true;
                err.transaction = self.transaction();
                err.completed_batches = completed_batches;
                err
            })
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
    const SQL: &str = "EXEC sys.sp_executesql N'
        SELECT CONVERT(int,@@SPID), CONVERT(nvarchar(128),DB_NAME()),
               CONVERT(nvarchar(128),SUSER_SNAME()), CONVERT(nvarchar(128),USER_NAME()),
               CONVERT(nvarchar(128),SERVERPROPERTY(''ProductVersion'')),
               CONVERT(nvarchar(256),SERVERPROPERTY(''Edition'')),
               CONVERT(int,@@TRANCOUNT), CONVERT(int,XACT_STATE())'";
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
