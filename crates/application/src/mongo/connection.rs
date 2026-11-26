use super::{BrowseRequest, BrowseSession, Error};
use crate::{Activity, connection::ConnectionMode};
use mongodb::{
    Client, Database,
    bson::doc,
    options::{ClientOptions, Credential, ServerAddress, Tls, TlsOptions},
};
use std::{env, fs::OpenOptions, io::Read, net::IpAddr, path::PathBuf, time::Duration};
use uuid::Uuid;

const MAX_PASSWORD_BYTES: u64 = 16 * 1024;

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
    let tls = match mode {
        ConnectionMode::VerifiedTls => Tls::Enabled(
            TlsOptions::builder()
                .ca_file_path(env::var_os("DS_MONGO_CA_FILE").map(PathBuf::from))
                .build(),
        ),
        #[cfg(feature = "fixtures")]
        ConnectionMode::LoopbackFixture => Tls::Disabled,
    };
    let options = ClientOptions::builder()
        .hosts(vec![ServerAddress::Tcp {
            host: host.clone(),
            port: Some(port),
        }])
        .app_name("DataStratum".to_owned())
        .credential(
            Credential::builder()
                .username(username)
                .password(password)
                .source(source)
                .build(),
        )
        .tls(tls)
        .direct_connection(true)
        .retry_reads(false)
        .max_pool_size(2)
        .connect_timeout(Duration::from_secs(5))
        .server_selection_timeout(Duration::from_secs(6))
        .build();
    Client::with_options(options)
        .map(|client| MongoConnection {
            database: client.database(&database),
            identity,
            host,
            port,
        })
        .map_err(|_| Error::Configuration)
}

pub struct MongoConnection {
    database: Database,
    identity: Uuid,
    host: String,
    port: u16,
}

impl MongoConnection {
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
        self.identity
    }

    /// Authenticate the pool connection before presenting it as connected.
    pub async fn verify(&self) -> Result<(), Error> {
        tokio::time::timeout(Duration::from_secs(8), async {
            self.database.run_command(doc! { "ping": 1 }).await
        })
        .await
        .map_err(|_| datastratum_mongodb::Error::TimedOut)?
        .map_err(datastratum_mongodb::Error::from)?;
        Ok(())
    }

    pub async fn browse(
        &self,
        request: BrowseRequest,
        activity: Activity,
    ) -> Result<BrowseSession, Error> {
        BrowseSession::new(self.database.clone(), request, self.identity, 1, activity).await
    }

    /// Close the connection after its cursors have been released.
    pub async fn close(self) -> Result<(), Error> {
        let client = self.database.client().clone();
        tokio::time::timeout(Duration::from_secs(8), async { client.shutdown().await })
            .await
            .map_err(|_| Error::ShutdownTimeout)
    }
}
