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
        Arc,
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
    username: String,
    password: Zeroizing<Vec<u8>>,
    tls: Option<TlsConnector>,
}

#[derive(PartialEq, Eq)]
struct Identity {
    version: Option<String>,
    run_id: Option<String>,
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

fn tls_config() -> Result<TlsConnector, Error> {
    let mut roots = RootCertStore::empty();
    if let Some(path) = env::var_os("DS_KEY_CA_FILE") {
        let pem = input_file(path.into(), 4 * 1024 * 1024, "DS_KEY_CA_FILE")?;
        for der in CertificateDer::pem_slice_iter(&pem) {
            roots
                .add(der.map_err(|_| Error::Setting("DS_KEY_CA_FILE"))?)
                .map_err(|_| Error::Setting("DS_KEY_CA_FILE"))?;
        }
        if roots.is_empty() {
            return Err(Error::Setting("DS_KEY_CA_FILE"));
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

impl Endpoint {
    fn configured(engine: KeyEngine, mode: Transport) -> Result<Self, Error> {
        let host = required("DS_KEY_HOST")?;
        if host.len() > 253 || ServerName::try_from(host.as_str()).is_err() {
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
        if username.len() > 255 || username.chars().any(char::is_control) {
            return Err(Error::Setting("DS_KEY_USERNAME"));
        }
        let path =
            env::var_os("DS_KEY_PASSWORD_FILE").ok_or(Error::Setting("DS_KEY_PASSWORD_FILE"))?;
        let mut password = input_file(path.into(), 16384, "DS_KEY_PASSWORD_FILE")?;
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
            Transport::VerifiedTls => Some(tls_config()?),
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
            username,
            password,
            tls,
        })
    }

    async fn open(&self) -> Result<(Wire, Identity), Error> {
        timeout(IO_DEADLINE, async {
            let socket = TcpStream::connect((self.host.as_str(), self.port))
                .await
                .map_err(|_| Error::Connection)?;
            let mut wire = if let Some(tls) = &self.tls {
                let name = ServerName::try_from(self.host.clone()).map_err(|_| Error::Tls)?;
                Wire::new(tls.connect(name, socket).await.map_err(|_| Error::Tls)?)
            } else {
                Wire::new(socket)
            };
            match wire
                .reply("AUTH", &[b"AUTH", self.username.as_bytes(), &self.password])
                .await?
            {
                Header::Text(text) if text == b"OK" => (),
                _ => return Err(Error::Protocol),
            }
            // AUTH succeeds on the untouched DB 0 socket. No elevated SELECT,
            // CLIENT or HELLO privileges are required for the browser.
            let identity = match wire.reply("INFO", &[b"INFO", b"server"]).await {
                Ok(Header::Bulk(length)) => {
                    parse_identity(self.engine, &wire.body(length, 32 * 1024).await?)?
                }
                Err(Error::Server { code, .. }) if code == "NOPERM" => Identity {
                    version: None,
                    run_id: None,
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
    for line in server.split(|b| *b == b'\n') {
        if let Some(at) = line.iter().position(|b| *b == b':') {
            let target = match &line[..at] {
                b"server_name" => &mut name,
                b"valkey_version" => &mut valkey,
                b"redis_version" => &mut redis,
                b"run_id" => &mut id,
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
    fn end(&self) {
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

impl KeyConnection {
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
    pub fn username(&self) -> &str {
        &self.endpoint.username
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
        let opened = self.endpoint.open().await.and_then(|(wire, identity)| {
            if identity != self.identity {
                return Err(Error::IdentityChanged);
            }
            Ok(KeyScan::new(wire, self.session.clone()))
        });
        flight.finish(opened)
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
