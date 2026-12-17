use crate::{
    Error, IO_DEADLINE, Inspection, KEY_BYTES, KeyEngine, VALUE_BYTES,
    resp::{Header, SharedWire, Wire},
    scan::KeyScan,
};
use datastratum_core::{KeyObservation, KeyStringPreview};
use std::{
    env,
    fs::OpenOptions,
    io::Read,
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        self, ClientConfig, RootCertStore,
        pki_types::{CertificateDer, ServerName, pem::PemObject},
    },
};
use zeroize::Zeroizing;

mod diagram;
mod discovery;
pub use discovery::DatabaseIndexes;
mod edit;
pub use edit::{StringConflict, StringEditOutcome};
mod grid;
mod hash;
mod movement;
pub use grid::{GridChange, GridOutcome, GridRequest};
pub use hash::HashValue;
pub use movement::{KeyImage, KeyMovement, KeyMovementOutcome, KeyMovementReader, KeyPayload};

#[derive(Clone, Copy, Debug)]
pub enum Transport {
    VerifiedTls,
    #[cfg(feature = "fixtures")]
    LoopbackFixture,
}

struct Endpoint {
    engine: KeyEngine,
    host: String,
    port: u16,
    credentials: Option<(String, Zeroizing<Vec<u8>>)>,
    database: u32,
    tls: Option<TlsConnector>,
    /// Each socket of this endpoint, including reopened and verification
    /// sockets, uses its own private SSH channel. Holding the route keeps it.
    route: Option<Arc<dyn datastratum_ssh::Route>>,
}

const MAX_CA_BYTES: usize = 4 * 1024 * 1024;
const MAX_PASSWORD_BYTES: usize = 16 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct Identity {
    version: Option<String>,
    run_id: Option<String>,
    standalone: Option<bool>,
}

fn input_file(
    path: PathBuf,
    limit: usize,
    setting: &'static str,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|_| Error::Setting(setting))?;
    let metadata = file.metadata().map_err(|_| Error::Setting(setting))?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(Error::Setting(setting));
    }
    let mut data = Zeroizing::new(Vec::with_capacity(metadata.len() as usize + 1));
    file.take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::Setting(setting))?;
    if data.len() > limit {
        return Err(Error::Setting(setting));
    }
    Ok(data)
}

fn tls_config(ca: Option<&[u8]>, setting: &'static str) -> Result<TlsConnector, Error> {
    let mut roots = RootCertStore::empty();
    if let Some(pem) = ca {
        for der in CertificateDer::pem_slice_iter(pem) {
            roots
                .add(der.map_err(|_| Error::Setting(setting))?)
                .map_err(|_| Error::Setting(setting))?;
        }
        if roots.is_empty() {
            return Err(Error::Setting(setting));
        }
    } else {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    }
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|_| Error::Tls)?
            .with_root_certificates(roots)
            .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

fn required(name: &'static str) -> Result<String, Error> {
    env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or(Error::Setting(name))
}

fn valid_host(host: &str) -> bool {
    host.len() <= 253 && ServerName::try_from(host).is_ok()
}

fn valid_username(username: &str) -> bool {
    !username.is_empty() && username.len() <= 255 && !username.chars().any(char::is_control)
}

impl Endpoint {
    fn configured(engine: KeyEngine, mode: Transport) -> Result<Self, Error> {
        let host = required("DS_KEY_HOST")?;
        if !valid_host(&host) {
            return Err(Error::Setting("DS_KEY_HOST"));
        }
        let port = match env::var("DS_KEY_PORT") {
            Ok(v) => v
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .ok_or(Error::Setting("DS_KEY_PORT"))?,
            Err(env::VarError::NotPresent) => 6379,
            Err(_) => return Err(Error::Setting("DS_KEY_PORT")),
        };
        let username = required("DS_KEY_USERNAME")?;
        if !valid_username(&username) {
            return Err(Error::Setting("DS_KEY_USERNAME"));
        }
        let path =
            env::var_os("DS_KEY_PASSWORD_FILE").ok_or(Error::Setting("DS_KEY_PASSWORD_FILE"))?;
        let mut password = input_file(path.into(), MAX_PASSWORD_BYTES, "DS_KEY_PASSWORD_FILE")?;
        if password.last() == Some(&b'\n') {
            password.pop();
            if password.last() == Some(&b'\r') {
                password.pop();
            }
        }
        if password.is_empty() {
            return Err(Error::Setting("DS_KEY_PASSWORD_FILE"));
        }
        let tls = match mode {
            Transport::VerifiedTls => {
                let ca = env::var_os("DS_KEY_CA_FILE")
                    .map(|path| input_file(path.into(), MAX_CA_BYTES, "DS_KEY_CA_FILE"))
                    .transpose()?;
                Some(tls_config(
                    ca.as_ref().map(|pem| pem.as_slice()),
                    "DS_KEY_CA_FILE",
                )?)
            }
            #[cfg(feature = "fixtures")]
            Transport::LoopbackFixture => {
                if !host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
                {
                    return Err(Error::Setting("DS_KEY_HOST"));
                }
                None
            }
        };
        Ok(Self {
            engine,
            host,
            port,
            credentials: Some((username, password)),
            database: 0,
            tls,
            route: None,
        })
    }

    async fn open(&self) -> Result<(Wire, Identity), Error> {
        self.open_database(self.database).await
    }

    async fn open_database(&self, database: u32) -> Result<(Wire, Identity), Error> {
        timeout(IO_DEADLINE, async {
            let mut wire = if let Some(route) = &self.route {
                let channel = route.open().map_err(|_| Error::Connection)?;
                if let Some(tls) = &self.tls {
                    let name = ServerName::try_from(self.host.clone()).map_err(|_| Error::Tls)?;
                    Wire::new(tls.connect(name, channel).await.map_err(|error| {
                        if error.kind() == std::io::ErrorKind::InvalidData {
                            Error::Tls
                        } else {
                            Error::Connection
                        }
                    })?)
                } else {
                    Wire::new(channel)
                }
            } else {
                let socket = TcpStream::connect((self.host.as_str(), self.port))
                    .await
                    .map_err(|_| Error::Connection)?;
                if let Some(tls) = &self.tls {
                    let name = ServerName::try_from(self.host.clone()).map_err(|_| Error::Tls)?;
                    Wire::new(tls.connect(name, socket).await.map_err(|_| Error::Tls)?)
                } else {
                    Wire::new(socket)
                }
            };
            if let Some((username, password)) = &self.credentials {
                match wire
                    .reply("AUTH", &[b"AUTH", username.as_bytes(), password])
                    .await?
                {
                    Header::Text(text) if text == b"OK" => (),
                    _ => return Err(Error::Protocol),
                }
            }
            // Each fresh socket starts in DB 0. Restricted accounts can
            // browse it without SELECT. A rejected selection drops this socket.
            if database != 0 {
                let index = database.to_string();
                match wire.reply("SELECT", &[b"SELECT", index.as_bytes()]).await? {
                    Header::Text(text) if text == b"OK" => (),
                    _ => return Err(Error::Protocol),
                }
            }
            let identity = match wire.reply("INFO", &[b"INFO", b"server"]).await {
                Ok(Header::Bulk(length)) => {
                    parse_identity(self.engine, &wire.body(length, 32 * 1024).await?)?
                }
                Err(Error::Server { code, .. }) if code == "NOPERM" => Identity {
                    version: None,
                    run_id: None,
                    standalone: None,
                },
                Err(error) => return Err(error),
                _ => return Err(Error::Protocol),
            };
            Ok((wire, identity))
        })
        .await
        .map_err(|_| Error::TimedOut)?
    }
}

fn parse_identity(expected: KeyEngine, server: &[u8]) -> Result<Identity, Error> {
    let mut name = None;
    let mut valkey = None;
    let mut redis = None;
    let mut id = None;
    let mut redis_mode = None;
    let mut server_mode = None;
    for line in server.split(|b| *b == b'\n') {
        if let Some(at) = line.iter().position(|b| *b == b':') {
            let target = match &line[..at] {
                b"server_name" => &mut name,
                b"valkey_version" => &mut valkey,
                b"redis_version" => &mut redis,
                b"run_id" => &mut id,
                b"redis_mode" => &mut redis_mode,
                b"server_mode" => &mut server_mode,
                _ => continue,
            };
            // An unrelated INFO field can contain a non-UTF-8 path.
            let value = &line[at + 1..];
            let value = std::str::from_utf8(value.strip_suffix(b"\r").unwrap_or(value))
                .map_err(|_| Error::Protocol)?;
            if target.replace(value).is_some() {
                return Err(Error::Protocol);
            }
        }
    }
    let (engine, version) = if let Some(v) = valkey {
        if name.is_some_and(|n| n != "valkey") {
            return Err(Error::Protocol);
        }
        (KeyEngine::Valkey, v)
    } else {
        if name.is_some_and(|n| n != "redis") {
            return Err(Error::EngineMismatch);
        }
        (KeyEngine::Redis, redis.ok_or(Error::Protocol)?)
    };
    if engine != expected {
        return Err(Error::EngineMismatch);
    }
    if redis_mode.is_some() && server_mode.is_some() && redis_mode != server_mode {
        return Err(Error::Protocol);
    }
    let id = id
        .filter(|v| v.len() == 40 && v.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or(Error::Protocol)?;
    if version.is_empty()
        || version.len() > 64
        || !version.as_bytes()[0].is_ascii_digit()
        || !version
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".+-".contains(&c))
    {
        return Err(Error::Protocol);
    }
    Ok(Identity {
        version: Some(version.to_owned()),
        run_id: Some(id.to_owned()),
        standalone: server_mode.or(redis_mode).map(|mode| mode == "standalone"),
    })
}

#[derive(Clone, Default)]
pub(super) struct Session(Arc<AtomicBool>);

impl Session {
    pub(super) fn start(&self) -> Result<Flight, Error> {
        if self.0.load(Ordering::Acquire) {
            return Err(Error::SessionEnded);
        }
        Ok(Flight {
            session: self.clone(),
            finished: false,
        })
    }
    pub(super) fn end(&self) {
        self.0.store(true, Ordering::Release);
    }
}

// If the caller drops a command future midway through a frame, another
// command cannot safely reuse that socket or its owner's native references.
pub(super) struct Flight {
    session: Session,
    finished: bool,
}
impl Flight {
    pub(super) fn finish<T>(mut self, result: Result<T, Error>) -> Result<T, Error> {
        if result.as_ref().is_err_and(|e| e.session_lost()) {
            return result;
        }
        self.finished = true;
        if self.session.0.load(Ordering::Acquire) {
            Err(Error::SessionEnded)
        } else {
            result
        }
    }
}
impl Drop for Flight {
    fn drop(&mut self) {
        if !self.finished {
            self.session.end();
        }
    }
}

pub struct KeyConnection {
    endpoint: Arc<Endpoint>,
    identity: Identity,
    inspector: SharedWire,
    session: Session,
}

/// A verified logical database with a fixed aggregate-only catalog read.
#[derive(Clone)]
pub struct CatalogKeyspace {
    endpoint: Arc<Endpoint>,
    identity: Identity,
    inspector: Weak<tokio::sync::Mutex<Option<Wire>>>,
    session: Session,
    database: u32,
}

impl CatalogKeyspace {
    /// Native process instance that authenticated this catalog reader.
    pub fn run_id(&self) -> Option<&str> {
        self.identity.run_id.as_deref()
    }

    pub fn database(&self) -> u32 {
        self.database
    }

    pub fn for_database(&self, database: u32) -> Result<Self, Error> {
        if database > i32::MAX as u32 {
            return Err(Error::Setting("logical database"));
        }
        if self.session.0.load(Ordering::Acquire) {
            return Err(Error::SessionEnded);
        }
        Ok(Self {
            database,
            ..self.clone()
        })
    }

    pub async fn count(&self) -> Result<u64, Error> {
        let mut wire = self.verified_wire().await?;
        let count = keyspace_count(&mut wire).await?;
        if self.session.0.load(Ordering::Acquire) {
            return Err(Error::SessionEnded);
        }
        Ok(count)
    }

    pub async fn confirm(&self) -> Result<(), Error> {
        let _wire = self.verified_wire().await?;
        Ok(())
    }

    /// Confirm that the actual admitted workbench sockets still belong to the
    /// same running server and account, and that the destination selected its
    /// reviewed logical database at admission. No socket changes databases.
    pub async fn confirm_handoff(&self, destination: &Self, database: u32) -> Result<(), Error> {
        let account = self.endpoint.credentials.as_ref().map(|(user, _)| user);
        let destination_account = destination
            .endpoint
            .credentials
            .as_ref()
            .map(|(user, _)| user);
        if destination.database != database
            || destination.endpoint.database != database
            || self.endpoint.engine != destination.endpoint.engine
            || self.identity != destination.identity
            || account != destination_account
        {
            return Err(Error::IdentityChanged);
        }
        self.confirm_inspector().await?;
        if !Weak::ptr_eq(&self.inspector, &destination.inspector) {
            destination.confirm_inspector().await?;
        }
        Ok(())
    }

    async fn confirm_inspector(&self) -> Result<(), Error> {
        let inspector = self.inspector.upgrade().ok_or(Error::SessionEnded)?;
        let mut socket = timeout(IO_DEADLINE, inspector.lock())
            .await
            .map_err(|_| Error::TimedOut)?;
        let flight = self.session.start()?;
        let mut wire = socket.take().ok_or(Error::SessionEnded)?;
        let observed = timeout(IO_DEADLINE, async {
            let Header::Bulk(bytes) = wire.reply("INFO", &[b"INFO", b"server"]).await? else {
                return Err(Error::Protocol);
            };
            let body = wire.body(bytes, 32 * 1024).await?;
            if parse_identity(self.endpoint.engine, &body)? != self.identity {
                return Err(Error::IdentityChanged);
            }
            Ok(())
        })
        .await
        .unwrap_or(Err(Error::TimedOut));
        if !observed.as_ref().is_err_and(Error::session_lost) {
            *socket = Some(wire);
        }
        flight.finish(observed)
    }

    async fn verified_wire(&self) -> Result<Wire, Error> {
        if self.session.0.load(Ordering::Acquire) {
            return Err(Error::SessionEnded);
        }
        let (wire, identity) = self.endpoint.open_database(self.database).await?;
        if identity != self.identity {
            return Err(Error::IdentityChanged);
        }
        if self.session.0.load(Ordering::Acquire) {
            return Err(Error::SessionEnded);
        }
        Ok(wire)
    }
}

async fn keyspace_count(wire: &mut Wire) -> Result<u64, Error> {
    timeout(IO_DEADLINE, async {
        match wire.reply("DBSIZE", &[b"DBSIZE"]).await? {
            Header::Integer(count) if count >= 0 => Ok(count as u64),
            _ => Err(Error::Protocol),
        }
    })
    .await
    .map_err(|_| Error::TimedOut)?
}

impl KeyConnection {
    pub fn catalog_keyspace(&self) -> Result<CatalogKeyspace, Error> {
        if self.is_ended() {
            return Err(Error::SessionEnded);
        }
        if self.identity.standalone != Some(true) || self.identity.run_id.is_none() {
            return Err(Error::IdentityChanged);
        }
        Ok(CatalogKeyspace {
            endpoint: self.endpoint.clone(),
            identity: self.identity.clone(),
            inspector: Arc::downgrade(&self.inspector),
            session: self.session.clone(),
            database: self.endpoint.database,
        })
    }
    /// Open an authenticated standalone endpoint from native saved-profile data.
    /// A private PEM bundle supplies all trust anchors for this profile. Once
    /// validated, its trust configuration is retained for scans and reconnects.
    pub async fn from_profile(
        engine: KeyEngine,
        host: String,
        port: u16,
        username: String,
        password: &[u8],
        database: u32,
        ca: Option<&[u8]>,
    ) -> Result<Self, Error> {
        Self::from_profile_via(engine, host, port, username, password, database, ca, None).await
    }

    /// As `from_profile`, optionally through a pinned SSH route to `host`:`port`.
    #[allow(clippy::too_many_arguments)]
    pub async fn from_profile_via(
        engine: KeyEngine,
        host: String,
        port: u16,
        username: String,
        password: &[u8],
        database: u32,
        ca: Option<&[u8]>,
        route: Option<Arc<dyn datastratum_ssh::Route>>,
    ) -> Result<Self, Error> {
        Self::connect_saved(
            engine,
            host,
            port,
            Some((username, password)),
            database,
            true,
            ca,
            route,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn connect_saved(
        engine: KeyEngine,
        host: String,
        port: u16,
        credentials: Option<(String, &[u8])>,
        database: u32,
        tls: bool,
        ca: Option<&[u8]>,
        route: Option<Arc<dyn datastratum_ssh::Route>>,
    ) -> Result<Self, Error> {
        if !valid_host(&host) {
            return Err(Error::Setting("host"));
        }
        if port == 0 {
            return Err(Error::Setting("port"));
        }
        let credentials = credentials
            .map(|(username, password)| {
                if !valid_username(&username) {
                    return Err(Error::Setting("ACL user"));
                }
                if password.is_empty() || password.len() > MAX_PASSWORD_BYTES {
                    return Err(Error::Setting("password"));
                }
                Ok((username, Zeroizing::new(password.to_vec())))
            })
            .transpose()?;
        if database > i32::MAX as u32 {
            return Err(Error::Setting("logical database"));
        }
        if ca.is_some_and(|pem| !tls || pem.len() > MAX_CA_BYTES) {
            return Err(Error::Setting("private CA"));
        }
        let tls = if tls {
            let ca = ca.map(<[u8]>::to_vec);
            Some(
                timeout(
                    IO_DEADLINE,
                    tokio::task::spawn_blocking(move || tls_config(ca.as_deref(), "private CA")),
                )
                .await
                .map_err(|_| Error::TimedOut)?
                .map_err(|_| Error::Tls)??,
            )
        } else {
            None
        };
        Self::open(Arc::new(Endpoint {
            engine,
            host,
            port,
            credentials,
            database,
            tls,
            route,
        }))
        .await
    }

    pub async fn from_environment(engine: KeyEngine, mode: Transport) -> Result<Self, Error> {
        let endpoint = timeout(
            IO_DEADLINE,
            tokio::task::spawn_blocking(move || Endpoint::configured(engine, mode)),
        )
        .await
        .map_err(|_| Error::TimedOut)?
        .map_err(|_| Error::Connection)??;
        Self::open(Arc::new(endpoint)).await
    }
    async fn open(endpoint: Arc<Endpoint>) -> Result<Self, Error> {
        let (wire, identity) = endpoint.open().await?;
        Ok(Self {
            endpoint,
            identity,
            inspector: Arc::new(tokio::sync::Mutex::new(Some(wire))),
            session: Session::default(),
        })
    }
    pub async fn reopen(&self) -> Result<Self, Error> {
        let fresh = Self::open(self.endpoint.clone()).await?;
        self.session.end();
        // A successful replacement retires the earlier inspection socket even
        // if its immutable configuration is retained by the host.
        if let Ok(mut idle) = self.inspector.try_lock() {
            idle.take();
        }
        Ok(fresh)
    }
    pub fn host(&self) -> &str {
        &self.endpoint.host
    }
    pub fn port(&self) -> u16 {
        self.endpoint.port
    }
    pub fn database(&self) -> u32 {
        self.endpoint.database
    }
    pub fn username(&self) -> &str {
        self.endpoint
            .credentials
            .as_ref()
            .map_or("", |(username, _)| username.as_str())
    }
    pub fn engine(&self) -> KeyEngine {
        self.endpoint.engine
    }
    pub fn version(&self) -> Option<&str> {
        self.identity.version.as_deref()
    }
    pub fn identity_verified(&self) -> bool {
        self.identity.version.is_some()
    }
    pub fn run_id(&self) -> Option<&str> {
        self.identity.run_id.as_deref()
    }
    pub fn verified_tls(&self) -> bool {
        self.endpoint.tls.is_some()
    }
    /// A separate authenticated socket. An original run ID, when available,
    /// must match before the caller is allowed to observe any keys.
    pub async fn fresh_for_verification(
        &self,
        original_run_id: Option<&str>,
    ) -> Result<Self, Error> {
        let fresh = Self::open(self.endpoint.clone()).await?;
        if original_run_id.is_some() && fresh.run_id() != original_run_id {
            return Err(Error::IdentityChanged);
        }
        Ok(fresh)
    }
    pub fn is_ended(&self) -> bool {
        self.session.0.load(Ordering::Acquire)
    }

    pub async fn scan(&self) -> Result<KeyScan, Error> {
        let flight = self.session.start()?;
        if !self.identity_verified() {
            // Without INFO's run_id a second connection behind the same TLS
            // endpoint might land on another server. Keep every observation
            // on the original authenticated socket.
            return flight.finish(Ok(KeyScan::shared(
                self.inspector.clone(),
                self.session.clone(),
            )));
        }
        let opened = self
            .same_server_socket()
            .await
            .map(|wire| KeyScan::new(wire, self.session.clone()));
        flight.finish(opened)
    }

    async fn same_server_socket(&self) -> Result<Wire, Error> {
        let (wire, identity) = self.endpoint.open().await?;
        if identity != self.identity {
            return Err(Error::IdentityChanged);
        }
        Ok(wire)
    }

    pub async fn inspect(&mut self, key: &[u8]) -> Result<Inspection, Error> {
        if key.len() > KEY_BYTES {
            return Err(Error::InvalidKey);
        }
        let flight = self.session.start()?;
        let result = timeout(IO_DEADLINE, async {
            let mut socket = self.inspector.lock().await;
            let mut wire = socket.take().ok_or(Error::SessionEnded)?;
            let result = inspect(&mut wire, key).await;
            if result.is_ok() {
                *socket = Some(wire);
            }
            result
        })
        .await
        .unwrap_or(Err(Error::TimedOut));
        flight.finish(result)
    }
}
impl Drop for KeyConnection {
    fn drop(&mut self) {
        self.session.end();
    }
}

fn observation(error: Error) -> Result<KeyObservation, Error> {
    if error.session_lost() {
        return Err(error);
    }
    match error {
        Error::Server { code, .. } => Ok(KeyObservation::Error { code }),
        other => Err(other),
    }
}
async fn inspect(wire: &mut Wire, key: &[u8]) -> Result<Inspection, Error> {
    let key_type = match wire.reply("TYPE", &[b"TYPE", key]).await {
        Ok(Header::Text(bytes))
            if !bytes.is_empty()
                && bytes.len() <= 64
                && bytes
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(c)) =>
        {
            KeyObservation::Value {
                value: String::from_utf8(bytes).map_err(|_| Error::Protocol)?,
            }
        }
        Ok(_) => return Err(Error::Protocol),
        Err(e) => observation(e)?,
    };
    let ttl = match wire.reply("PTTL", &[b"PTTL", key]).await {
        Ok(Header::Integer(ms)) if ms >= -2 => KeyObservation::Value {
            value: ms.to_string(),
        },
        Ok(_) => return Err(Error::Protocol),
        Err(e) => observation(e)?,
    };
    let value = if matches!(&key_type,KeyObservation::Value{value} if value=="string") {
        match wire
            .reply("GETRANGE", &[b"GETRANGE", key, b"0", b"4096"])
            .await
        {
            Ok(Header::Bulk(size)) => {
                let mut bytes = wire.body(size, VALUE_BYTES + 1).await?;
                let more = bytes.len() > VALUE_BYTES;
                bytes.truncate(VALUE_BYTES);
                KeyStringPreview::Bytes { bytes, more }
            }
            Ok(_) => return Err(Error::Protocol),
            Err(Error::Server { code, .. }) if !matches!(code.as_str(), "WRONGPASS" | "NOAUTH") => {
                KeyStringPreview::Error { code }
            }
            Err(e) => return Err(e),
        }
    } else {
        KeyStringPreview::Skipped
    };
    Ok(Inspection {
        key_type,
        ttl,
        value,
    })
}
