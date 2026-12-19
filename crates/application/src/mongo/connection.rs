use super::{BrowseRequest, BrowseSession, Error};
use crate::{Activity, connection::ConnectionMode};
use datastratum_core::ProfileFields;
use datastratum_mongodb::edit::GuardedDatabase;
use mongodb::{
    Client,
    bson::doc,
    error::{Error as MongoError, ErrorKind},
    event::{EventHandler, sdam::SdamEvent},
    options::{ClientOptions, Credential, ServerAddress, Socks5Proxy, Tls, TlsOptions},
};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::OpenOptions,
    io::{Read, Write},
    net::IpAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::NamedTempFile;
use uuid::Uuid;

#[cfg(test)]
mod aggregation_tests;
#[cfg(test)]
mod edit_tests;

const MAX_PASSWORD_BYTES: u64 = 16 * 1024;
const MAX_LAUNCHER_CA_BYTES: u64 = 4 * 1024 * 1024;

fn private_ca_file(bytes: &[u8]) -> Result<NamedTempFile, Error> {
    let mut file = tempfile::Builder::new()
        .prefix("datastratum-ca-")
        .suffix(".pem")
        .tempfile()
        .map_err(|_| Error::Configuration)?;
    file.write_all(bytes).map_err(|_| Error::Configuration)?;
    file.flush().map_err(|_| Error::Configuration)?;
    Ok(file)
}

fn launcher_ca(path: PathBuf) -> Result<NamedTempFile, Error> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|_| Error::Configuration)?;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX_LAUNCHER_CA_BYTES)
    {
        return Err(Error::Configuration);
    }
    let mut bytes = Vec::new();
    file.take(MAX_LAUNCHER_CA_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Configuration)?;
    if bytes.len() as u64 > MAX_LAUNCHER_CA_BYTES {
        return Err(Error::Configuration);
    }
    private_ca_file(&bytes)
}

fn required(variable: &'static str) -> Result<String, Error> {
    env::var(variable)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or(Error::Setting(variable))
}

fn validate_target(host: &str, mode: ConnectionMode) -> Result<(), Error> {
    if host.parse::<IpAddr>().is_err()
        && (host.is_empty()
            || host.len() > 253
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)))
    {
        return Err(Error::Setting("DS_MONGO_HOST"));
    }
    match mode {
        ConnectionMode::VerifiedTls => Ok(()),
        #[cfg(feature = "fixtures")]
        ConnectionMode::LoopbackFixture => {
            if host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
                Ok(())
            } else {
                Err(Error::FixtureHost)
            }
        }
    }
}

fn database_name(name: String, variable: &'static str) -> Result<String, Error> {
    if name.is_empty() || name.len() >= 64 || name.contains(['\0', '/', '\\', '.', ' ', '"', '$']) {
        Err(Error::Setting(variable))
    } else {
        Ok(name)
    }
}

fn read_password(path: PathBuf) -> Result<String, Error> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Opening a FIFO can otherwise wait indefinitely before metadata is available.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|_| Error::PasswordFile)?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(Error::PasswordFile);
    }
    let mut password = String::new();
    file.take(MAX_PASSWORD_BYTES + 1)
        .read_to_string(&mut password)
        .map_err(|_| Error::PasswordFile)?;
    if password.len() as u64 > MAX_PASSWORD_BYTES {
        return Err(Error::PasswordFile);
    }
    if password.ends_with('\n') {
        password.pop();
        if password.ends_with('\r') {
            password.pop();
        }
    }
    if password.is_empty() {
        return Err(Error::PasswordFile);
    }
    Ok(password)
}

/// Opens a handle to an explicitly selected server. Authentication and server
/// selection take place at the first audited database operation.
pub fn connection_from_environment(
    mode: ConnectionMode,
    identity: Uuid,
) -> Result<MongoConnection, Error> {
    let host = required("DS_MONGO_HOST")?;
    validate_target(&host, mode)?;
    let port = match env::var("DS_MONGO_PORT") {
        Ok(raw) => raw
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or(Error::Setting("DS_MONGO_PORT"))?,
        Err(env::VarError::NotPresent) => 27017,
        Err(_) => return Err(Error::Setting("DS_MONGO_PORT")),
    };
    let database = database_name(required("DS_MONGO_DATABASE")?, "DS_MONGO_DATABASE")?;
    let source = match env::var("DS_MONGO_AUTH_DATABASE") {
        Ok(name) => database_name(name, "DS_MONGO_AUTH_DATABASE")?,
        Err(env::VarError::NotPresent) => database.clone(),
        Err(_) => return Err(Error::Setting("DS_MONGO_AUTH_DATABASE")),
    };
    let username = required("DS_MONGO_USERNAME")?;
    let password_path = env::var_os("DS_MONGO_PASSWORD_FILE")
        .filter(|value| !value.is_empty())
        .ok_or(Error::Setting("DS_MONGO_PASSWORD_FILE"))?;
    let password = read_password(password_path.into())?;
    let (tls, ca_file) = match mode {
        ConnectionMode::VerifiedTls => {
            // Independently verifying a write must keep the original trust,
            // even if the launcher CA path changes after this session opens.
            let file = env::var_os("DS_MONGO_CA_FILE")
                .map(PathBuf::from)
                .map(launcher_ca)
                .transpose()?;
            let tls = Tls::Enabled(
                TlsOptions::builder()
                    .ca_file_path(file.as_ref().map(|f| f.path().to_owned()))
                    .build(),
            );
            (tls, file)
        }
        #[cfg(feature = "fixtures")]
        ConnectionMode::LoopbackFixture => (Tls::Disabled, None),
    };
    Endpoint {
        host,
        port,
        database,
    }
    .open(
        Some(
            Credential::builder()
                .username(username)
                .password(password)
                .source(source)
                .build(),
        ),
        tls,
        (identity, 1),
        ca_file,
        None,
    )
}

struct Endpoint {
    host: String,
    port: u16,
    database: String,
}

fn tls_failure(cause: &MongoError) -> bool {
    match cause.kind.as_ref() {
        ErrorKind::InvalidTlsConfig { .. } => true,
        ErrorKind::Io(io) => io
            .get_ref()
            .is_some_and(|cause| cause.is::<rustls::Error>()),
        _ => false,
    }
}

impl Endpoint {
    fn open(
        self,
        credential: Option<Credential>,
        tls: Tls,
        owner: (Uuid, u32),
        ca_file: Option<NamedTempFile>,
        forward: Option<Arc<datastratum_ssh::Forward>>,
    ) -> Result<MongoConnection, Error> {
        let Self {
            host,
            port,
            database,
        } = self;
        // Server selection wraps a heartbeat failure in a text-only timeout.
        // Keep only the typed TLS observation for this single endpoint.
        let tls_failed = Arc::new(AtomicBool::new(false));
        let monitor = tls_failed.clone();
        let options = ClientOptions::builder()
            .hosts(vec![ServerAddress::Tcp {
                host: host.clone(),
                port: Some(port),
            }])
            .app_name("DataStratum".to_owned())
            .credential(credential)
            .tls(tls)
            .sdam_event_handler(EventHandler::callback(move |event| {
                if let SdamEvent::ServerHeartbeatFailed(failure) = event {
                    monitor.store(tls_failure(&failure.failure), Ordering::Relaxed);
                }
            }))
            .direct_connection(true)
            .retry_reads(false)
            .retry_writes(false)
            .max_pool_size(2)
            .connect_timeout(Duration::from_secs(5))
            .server_selection_timeout(Duration::from_secs(6))
            .build();
        let mut options = options;
        if let Some(forward) = &forward {
            // Every client built from these options, including monitors and
            // independent verification clients, connects through the proxy.
            // TLS still verifies `host`, which the proxy alone may reach.
            let address = forward.address();
            options.socks5_proxy = Some(
                Socks5Proxy::builder()
                    .host(address.ip().to_string())
                    .port(address.port())
                    .authentication(forward.socks5_credentials())
                    .build(),
            );
        }
        GuardedDatabase::open(options.clone(), &database)
            .map(|database| MongoConnection {
                database,
                owner,
                options,
                tls_failed,
                _ca_file: ca_file,
                _forward: forward,
                host,
                port,
            })
            .map_err(|_| Error::Configuration)
    }
}

pub struct MongoConnection {
    database: GuardedDatabase,
    owner: (Uuid, u32),
    // Original native settings are retained for explicit verification on an
    // independent authenticated client. No credential or URI is exported.
    options: ClientOptions,
    tls_failed: Arc<AtomicBool>,
    // The driver may rebuild TLS state for a new pool connection.
    _ca_file: Option<NamedTempFile>,
    // The SSH proxy outlives every client built from `options`.
    _forward: Option<Arc<datastratum_ssh::Forward>>,
    host: String,
    port: u16,
}

impl MongoConnection {
    /// The host supplies native credential material and the certificate bytes bound
    /// to the profile.
    pub fn from_profile(
        fields: &ProfileFields,
        host: String,
        password: &str,
        ca: Option<&[u8]>,
        owner: (Uuid, u32),
    ) -> Result<Self, Error> {
        Self::from_profile_via(fields, host, password, ca, owner, None)
    }

    /// As `from_profile`. A profile with an SSH route must supply its SOCKS5
    /// forward, which admits only this profile's logical host and port.
    pub fn from_profile_via(
        fields: &ProfileFields,
        host: String,
        password: &str,
        ca: Option<&[u8]>,
        owner: (Uuid, u32),
        forward: Option<Arc<datastratum_ssh::Forward>>,
    ) -> Result<Self, Error> {
        Self::connect_saved(fields, host, Some(password), ca, owner, forward)
    }

    pub fn connect_saved(
        fields: &ProfileFields,
        host: String,
        password: Option<&str>,
        ca: Option<&[u8]>,
        owner: (Uuid, u32),
        forward: Option<Arc<datastratum_ssh::Forward>>,
    ) -> Result<Self, Error> {
        let settings = fields.mongo.as_ref().ok_or(Error::Configuration)?;
        if fields.ssh.is_some() != forward.is_some()
            || fields.uses_password() != password.is_some()
            || password.is_some_and(str::is_empty)
            || (!fields.uses_tls() && (settings.ca.is_some() || ca.is_some()))
        {
            return Err(Error::Configuration);
        }
        validate_target(&host, ConnectionMode::VerifiedTls)?;
        let ca_file = match (&settings.ca, ca) {
            (None, None) => None,
            (Some(identity), Some(bytes))
                if identity.sha256 == format!("{:x}", Sha256::digest(bytes)) =>
            {
                // NamedTempFile creates an exclusive file with user-only permissions.
                Some(private_ca_file(bytes)?)
            }
            _ => return Err(Error::Configuration),
        };
        let tls = if fields.uses_tls() {
            Tls::Enabled(
                TlsOptions::builder()
                    .ca_file_path(ca_file.as_ref().map(|file| file.path().to_owned()))
                    .build(),
            )
        } else {
            Tls::Disabled
        };
        let credential = password
            .map(|password| {
                Ok::<_, Error>(
                    Credential::builder()
                        .username(fields.username.clone())
                        .password(password.to_owned())
                        .source(database_name(
                            fields.authentication_database().to_owned(),
                            "authentication database",
                        )?)
                        .build(),
                )
            })
            .transpose()?;
        Endpoint {
            host,
            port: fields.port,
            database: database_name(fields.initial_database().to_owned(), "database")?,
        }
        .open(credential, tls, owner, ca_file, forward)
    }
    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn database_name(&self) -> &str {
        self.database.name()
    }
    pub fn identity(&self) -> Uuid {
        self.owner.0
    }

    pub fn database_user(&self) -> &str {
        self.options
            .credential
            .as_ref()
            .and_then(|c| c.username.as_deref())
            .unwrap_or_default()
    }

    pub fn uses_credentials(&self) -> bool {
        self.options.credential.is_some()
    }

    pub fn aggregation(
        &self,
        collection: &str,
        spec: &datastratum_core::MongoAggregateSpec,
    ) -> Result<datastratum_mongodb::aggregation::Aggregation, Error> {
        Ok(datastratum_mongodb::aggregation::Aggregation::new(
            self.options.clone(),
            self.database_name(),
            collection,
            spec,
        )?)
    }

    pub async fn update_permission(
        &self,
        collection: &str,
    ) -> datastratum_mongodb::edit::UpdatePermission {
        let Some(source) = self
            .options
            .credential
            .as_ref()
            .and_then(|c| c.source.as_deref())
        else {
            return datastratum_mongodb::edit::anonymous_update_permission(
                &self.database,
                collection,
            )
            .await;
        };
        datastratum_mongodb::edit::update_permission(
            &self.database,
            collection,
            self.database_user(),
            source,
        )
        .await
    }

    pub async fn apply_int64(
        &self,
        collection: &str,
        capture: &datastratum_mongodb::edit::Int64Capture,
        proposed: i64,
    ) -> datastratum_mongodb::edit::EditOutcome {
        datastratum_mongodb::edit::apply_int64(&self.database, collection, capture, proposed).await
    }

    pub async fn apply_grid_change(
        &self,
        collection: &str,
        change: &datastratum_mongodb::grid::Change,
    ) -> datastratum_mongodb::edit::EditOutcome {
        datastratum_mongodb::grid::apply(&self.database, collection, change).await
    }

    pub async fn verify_grid_change(
        &self,
        collection: &str,
        change: &datastratum_mongodb::grid::Change,
    ) -> Result<datastratum_mongodb::grid::Observation, Error> {
        let client =
            Client::with_options(self.options.clone()).map_err(|_| Error::Configuration)?;
        let result = datastratum_mongodb::grid::verify(
            &client.database(self.database_name()),
            collection,
            change,
        )
        .await;
        let closed =
            tokio::time::timeout(Duration::from_secs(3), client.shutdown().immediate(true)).await;
        let observation = result?;
        closed.map_err(|_| Error::ShutdownTimeout)?;
        Ok(observation)
    }

    pub async fn observe_int64(
        &self,
        collection: &str,
        capture: &datastratum_mongodb::edit::Int64Capture,
    ) -> Result<datastratum_mongodb::edit::ObservedField, Error> {
        Ok(datastratum_mongodb::edit::observe_int64(&self.database, collection, capture).await?)
    }

    pub async fn observe_int64_fresh(
        &self,
        collection: &str,
        capture: &datastratum_mongodb::edit::Int64Capture,
    ) -> Result<datastratum_mongodb::edit::ObservedField, Error> {
        // A new pool authenticates independently and cannot reuse a connection,
        // logical session or snapshot from the write. The read selects primary.
        let client =
            Client::with_options(self.options.clone()).map_err(|_| Error::Configuration)?;
        let observed = datastratum_mongodb::edit::observe_int64(
            &client.database(self.database_name()),
            collection,
            capture,
        )
        .await;
        let closed = tokio::time::timeout(Duration::from_secs(3), async {
            client.shutdown().immediate(true).await
        })
        .await;
        let observed = observed?;
        closed.map_err(|_| Error::ShutdownTimeout)?;
        Ok(observed)
    }

    /// Check the configured database before presenting the connection.
    pub async fn verify(&self) -> Result<(), Error> {
        tokio::time::timeout(Duration::from_secs(8), async {
            let request = if self.options.credential.is_some() {
                doc! { "ping": 1 }
            } else {
                // MongoDB accepts ping before authentication. Verify collection
                // access without fetching names or documents for a no-credential profile.
                doc! {
                    "listCollections": 1,
                    "filter": { "name": "" },
                    "nameOnly": true,
                    "cursor": { "batchSize": 1 },
                    "maxTimeMS": 5000
                }
            };
            self.database.run_command(request).await
        })
        .await
        .map_err(|_| datastratum_mongodb::Error::TimedOut)?
        .map_err(|cause| {
            if tls_failure(&cause)
                || (matches!(cause.kind.as_ref(), ErrorKind::ServerSelection { .. })
                    && self.tls_failed.load(Ordering::Relaxed))
            {
                Error::Tls
            } else {
                Error::from(datastratum_mongodb::Error::from(cause))
            }
        })?;
        Ok(())
    }

    pub async fn browse(
        &self,
        request: BrowseRequest,
        activity: Activity,
    ) -> Result<BrowseSession, Error> {
        BrowseSession::new(
            self.database.clone(),
            request,
            self.owner.0,
            self.owner.1,
            activity,
        )
        .await
    }

    /// Refuses a view or a time series collection, which the grid cannot page by `_id`.
    /// The check owns its own handle, so the caller need not hold the connection while
    /// it waits for the server.
    pub fn refuse_views(
        &self,
        collection: &str,
    ) -> impl Future<Output = Result<(), datastratum_mongodb::Error>> + Send + 'static {
        let database = self.database.clone();
        let collection = collection.to_owned();
        async move { datastratum_mongodb::keyset::refuse_views(&database, &collection).await }
    }

    /// A Table Data reader of one collection by key in both directions. Check the name
    /// with [`Self::refuse_views`] first.
    pub async fn grid(
        &self,
        collection: &str,
        filter: Option<&datastratum_core::MongoEqualityFilter>,
        query: Option<&datastratum_core::MongoGridQuery>,
        activity: Activity,
    ) -> Result<super::GridReader, Error> {
        super::GridReader::new(
            self.database.clone(),
            collection,
            filter,
            query,
            self.owner,
            activity,
        )
        .await
    }

    /// Stops this user's server operations tagged with `comment`.
    pub async fn cancel(&self, comment: &str) -> Result<usize, datastratum_mongodb::Error> {
        datastratum_mongodb::keyset::cancel(&self.database, comment).await
    }

    pub async fn discover_databases(
        &self,
        after: Option<&str>,
    ) -> Result<Vec<String>, datastratum_mongodb::Error> {
        datastratum_mongodb::discover_databases(&self.database, after).await
    }

    pub async fn ai_catalog_authority(
        &self,
    ) -> Result<datastratum_mongodb::CatalogAuthority, datastratum_mongodb::Error> {
        datastratum_mongodb::catalog_authority(&self.database).await
    }

    pub async fn ai_catalog_databases(
        &self,
        exact: Option<&str>,
    ) -> Result<Vec<String>, datastratum_mongodb::Error> {
        datastratum_mongodb::catalog_databases(&self.database, exact).await
    }

    pub async fn live_diagram(
        &self,
        page: &datastratum_core::DiagramPage,
    ) -> Result<datastratum_core::LiveDiagram, datastratum_mongodb::Error> {
        datastratum_mongodb::diagram::live_diagram(&self.database, page).await
    }

    pub fn movement(&self) -> datastratum_mongodb::movement::Session {
        datastratum_mongodb::movement::Session::new(&self.database)
    }

    pub fn movement_verifier(&self) -> Result<datastratum_mongodb::movement::Independent, Error> {
        self.movement_verifier_for_database(self.database_name())
    }

    pub fn movement_verifier_for_database(
        &self,
        name: &str,
    ) -> Result<datastratum_mongodb::movement::Independent, Error> {
        let name = database_name(name.to_owned(), "database")?;
        let database =
            GuardedDatabase::open(self.options.clone(), &name).map_err(|_| Error::Configuration)?;
        Ok(datastratum_mongodb::movement::Independent::new(database))
    }

    pub async fn validator(
        &self,
        collection: &str,
    ) -> Result<datastratum_mongodb::validator::Capture, datastratum_mongodb::Error> {
        datastratum_mongodb::validator::read(&self.database, collection).await
    }

    pub async fn preview_validator(
        &self,
        collection: &str,
        validator: &datastratum_mongodb::validator::Proposal,
    ) -> Result<bool, datastratum_mongodb::Error> {
        datastratum_mongodb::validator::preview(&self.database, collection, validator).await
    }

    pub async fn apply_validator(
        &self,
        collection: &str,
        expected: &datastratum_mongodb::validator::Capture,
        rule: &datastratum_mongodb::validator::Proposal,
        before_dispatch: impl AsyncFnOnce() -> bool,
    ) -> datastratum_mongodb::edit::EditOutcome {
        datastratum_mongodb::validator::apply(
            &self.database,
            collection,
            expected,
            rule,
            before_dispatch,
        )
        .await
    }

    pub async fn verify_validator(
        &self,
        collection: &str,
        expected: &datastratum_mongodb::validator::Capture,
        rule: &datastratum_mongodb::validator::Proposal,
    ) -> Result<String, Error> {
        let client =
            Client::with_options(self.options.clone()).map_err(|_| Error::Configuration)?;
        let result = datastratum_mongodb::validator::verify(
            &client.database(self.database_name()),
            collection,
            expected,
            rule,
        )
        .await;
        let closed =
            tokio::time::timeout(Duration::from_secs(3), client.shutdown().immediate(true)).await;
        let observation = result?;
        closed.map_err(|_| Error::ShutdownTimeout)?;
        Ok(observation)
    }

    /// Close the connection after its cursors have been released.
    pub async fn close(self) -> Result<(), Error> {
        let client = self.database.client().clone();
        tokio::time::timeout(Duration::from_secs(8), async { client.shutdown().await })
            .await
            .map_err(|_| Error::ShutdownTimeout)
    }
}
