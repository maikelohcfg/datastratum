pub(crate) mod mysql;
pub(crate) mod sqlserver;
#[cfg(test)]
mod ssh_fixture;
use crate::tunnel::{self, Tunnel};
use datastratum_core::{ProfileCheck, ProfileCheckStatus, ProfileCredentialScope, ProfileFields};
use datastratum_credentials::SecretValue;
use datastratum_postgres::{Config, Error, Session};
use std::{sync::Arc, time::Duration};

pub struct Material {
    pub fields: ProfileFields,
    pub secret: Option<SecretValue>,
    pub pinned: Option<String>,
    pub ca: Option<Vec<u8>>,
}

pub struct LiveDatabase {
    pub session: Session,
}

pub fn diagnostic(status: ProfileCheckStatus, message: &str) -> ProfileCheck {
    ProfileCheck {
        status,
        message: message.into(),
        sqlstate: None,
        server_code: None,
        mysql_identity: None,
        key_identity: None,
        presented_fingerprint: None,
        pinned_fingerprint: None,
    }
}

impl Material {
    pub(crate) fn connection_test_transport(&self) -> &'static str {
        match (self.fields.uses_tls(), self.fields.ssh.is_some()) {
            (true, false) => "verified TLS",
            (true, true) => "verified TLS through the pinned SSH route",
            (false, false) => "unencrypted TCP",
            (false, true) => "the pinned SSH route without database TLS",
        }
    }

    fn password(&self) -> Result<Option<&[u8]>, Box<ProfileCheck>> {
        if !self.fields.uses_password() {
            return Ok(None);
        }
        self.secret
            .as_ref()
            .map(SecretValue::expose)
            .filter(|password| !password.is_empty())
            .map(Some)
            .ok_or_else(|| {
                Box::new(diagnostic(
                    ProfileCheckStatus::AuthError,
                    "Use native entry to attach a credential for this target.",
                ))
            })
    }

    /// Compare the bastion's presented key with this profile's pin and build
    /// the route to the profile's logical database endpoint. Every session the
    /// profile opens calls this, so a changed key blocks each new connection.
    pub(crate) async fn route(&self) -> Result<Option<Arc<Tunnel>>, ProfileCheck> {
        use ProfileCheckStatus::{ChangedHostKey, NeedsHostKey, Unavailable};
        let Some(bastion) = &self.fields.ssh else {
            return Ok(None);
        };
        let presented = tunnel::observe(bastion)
            .await
            .map_err(|e| diagnostic(Unavailable, e))?;
        if self.pinned.as_deref() != Some(&presented) {
            let changed = self.pinned.is_some();
            let mut check = if changed {
                diagnostic(
                    ChangedHostKey,
                    "The bastion host key changed. The connection was blocked.",
                )
            } else {
                diagnostic(
                    NeedsHostKey,
                    "Compare the presented host fingerprint with an independent source.",
                )
            };
            check.presented_fingerprint = datastratum_profiles::fingerprint(&presented).ok();
            check.pinned_fingerprint = self
                .pinned
                .as_deref()
                .and_then(|k| datastratum_profiles::fingerprint(k).ok());
            return Err(check);
        }
        let host = datastratum_profiles::canonical_host(&self.fields.host)
            .ok_or_else(|| diagnostic(ProfileCheckStatus::Error, "Invalid database host."))?;
        Tunnel::new(&host, self.fields.port, bastion, &presented)
            .map(|tunnel| Some(Arc::new(tunnel)))
            .map_err(|e| diagnostic(Unavailable, e))
    }

    pub async fn connect_key(self) -> Result<datastratum_keyvalue::KeyConnection, KeyProfileError> {
        use datastratum_core::KeyProfileEngine;
        use datastratum_keyvalue::{KeyConnection, KeyEngine};
        let error = KeyProfileError::Invalid;
        datastratum_profiles::validate(&self.fields)
            .map_err(|_| error("Invalid key profile settings."))?;
        let family = self
            .fields
            .key
            .as_ref()
            .ok_or_else(|| error("Expected a Redis or Valkey profile."))?
            .engine;
        let engine = match family {
            KeyProfileEngine::Redis => KeyEngine::Redis,
            KeyProfileEngine::Valkey => KeyEngine::Valkey,
        };
        let database = datastratum_profiles::logical_database(self.fields.initial_database())
            .map_err(|_| error("Invalid logical database."))?;
        let host = datastratum_profiles::canonical_host(&self.fields.host)
            .ok_or_else(|| error("Invalid database host."))?;
        let route = self
            .route()
            .await
            .map_err(|check| KeyProfileError::Route(Box::new(check)))?;
        let credentials = self
            .password()
            .map_err(|_| KeyProfileError::CredentialRequired)?
            .map(|password| (self.fields.username.clone(), password));
        KeyConnection::connect_saved(
            engine,
            host,
            self.fields.port,
            credentials,
            database,
            self.fields.uses_tls(),
            self.ca.as_deref(),
            route.map(|route| route as Arc<dyn datastratum_ssh::Route>),
        )
        .await
        .map_err(KeyProfileError::Driver)
    }

    pub async fn connect_mongo(
        self,
        owner: (uuid::Uuid, u32),
    ) -> Result<datastratum_application::mongo::MongoConnection, ProfileCheck> {
        use datastratum_application::mongo::MongoConnection;
        let proxy = match self.route().await? {
            Some(route) => {
                let host =
                    datastratum_profiles::canonical_host(&self.fields.host).ok_or_else(|| {
                        diagnostic(ProfileCheckStatus::Error, "Invalid MongoDB host.")
                    })?;
                // The driver keeps the logical hostname for TLS. The proxy admits
                // only that host and port, so topology discovery cannot leave the route.
                let forward = datastratum_ssh::Forward::socks5(route, &host, self.fields.port)
                    .await
                    .map_err(|_| {
                        diagnostic(
                            ProfileCheckStatus::Unavailable,
                            "Could not open the private SSH route for MongoDB.",
                        )
                    })?;
                Some(Arc::new(forward))
            }
            None => None,
        };
        let client = tokio::task::spawn_blocking(move || {
            let host = datastratum_profiles::canonical_host(&self.fields.host)
                .ok_or_else(|| diagnostic(ProfileCheckStatus::Error, "Invalid MongoDB host."))?;
            let password = self
                .password()?
                .map(std::str::from_utf8)
                .transpose()
                .map_err(|_| {
                    Box::new(diagnostic(
                        ProfileCheckStatus::AuthError,
                        "The native MongoDB credential is not valid text.",
                    ))
                })?;
            MongoConnection::connect_saved(
                &self.fields,
                host,
                password,
                self.ca.as_deref(),
                owner,
                proxy,
            )
            .map_err(|error| Box::new(mongo_diagnostic(error)))
        })
        .await
        .map_err(|_| {
            diagnostic(
                ProfileCheckStatus::Unavailable,
                "The native MongoDB connection worker stopped.",
            )
        })?
        .map_err(|check| *check)?;
        if let Err(cause) = client.verify().await {
            let _ = client.close().await;
            return Err(mongo_diagnostic(cause));
        }
        Ok(client)
    }

    pub async fn connect(self, ca: Option<&[u8]>) -> Result<LiveDatabase, ProfileCheck> {
        use ProfileCheckStatus::*;
        if self.fields.engine() != datastratum_core::ProfileEngine::Postgresql {
            return Err(diagnostic(
                Error,
                "This profile requires its selected database driver.",
            ));
        }
        datastratum_profiles::validate(&self.fields)
            .map_err(|_| diagnostic(Error, "Invalid PostgreSQL profile settings."))?;
        let mut config = Config::new();
        let host = datastratum_profiles::canonical_host(&self.fields.host)
            .ok_or_else(|| diagnostic(Error, "Invalid database host."))?;
        config
            .host(host)
            .dbname(self.fields.initial_database())
            .user(&self.fields.username)
            .connect_timeout(Duration::from_secs(6));
        let tunnel = self.route().await?;
        if tunnel.is_none() {
            config.port(self.fields.port);
        }
        let legacy_passwordless = self.fields.authentication.is_none()
            && self.fields.uses_tls()
            && self.fields.credential_scope() == ProfileCredentialScope::Database;
        let password = if legacy_passwordless && self.secret.is_none() {
            // Old PostgreSQL profiles could authenticate without an attachment.
            None
        } else {
            self.password().map_err(|check| *check)?
        };
        if let Some(password) = password {
            config.password(password);
        }
        let session = if self.fields.uses_tls() {
            match tunnel {
                Some(route) => Session::connect_ssh(config, ca, route).await,
                None => Session::connect(config, ca).await,
            }
        } else {
            Session::connect_plain(
                config,
                tunnel.map(|route| route as Arc<dyn datastratum_ssh::Route>),
            )
            .await
        }
        .map_err(pg_diagnostic)?;
        Result::Ok(LiveDatabase { session })
    }
}

pub fn mongo_diagnostic(error: datastratum_application::mongo::Error) -> ProfileCheck {
    use ProfileCheckStatus::*;
    use datastratum_application::mongo::Error;
    use datastratum_mongodb::Error as Driver;
    match error {
        Error::Database(Driver::Server(code)) => {
            let mut check = if code == 18 {
                diagnostic(
                    AuthError,
                    "MongoDB rejected authentication. Check the database user, authentication database and credential.",
                )
            } else if code == 13 {
                diagnostic(AuthError, "MongoDB denied access to the selected database.")
            } else {
                diagnostic(
                    ProfileCheckStatus::Error,
                    "MongoDB rejected the connection request.",
                )
            };
            check.server_code = Some(code);
            check
        }
        Error::Database(Driver::Authentication) => diagnostic(
            AuthError,
            "MongoDB rejected authentication. Check the database user, authentication database and credential.",
        ),
        Error::Tls => diagnostic(
            TlsError,
            "TLS verification failed. Check the MongoDB hostname and certificate authority.",
        ),
        Error::Configuration => diagnostic(
            ProfileCheckStatus::Error,
            "The native MongoDB configuration or selected certificate authority could not be opened.",
        ),
        Error::ShutdownTimeout => diagnostic(
            Unavailable,
            "The MongoDB test session did not confirm closure.",
        ),
        _ => diagnostic(
            Unavailable,
            "The MongoDB connection could not be opened. Check the endpoint and network.",
        ),
    }
}

pub fn pg_diagnostic(error: Error) -> ProfileCheck {
    match error {
        Error::Database { sqlstate, .. } => {
            let mut check = if sqlstate.starts_with("28") {
                diagnostic(
                    ProfileCheckStatus::AuthError,
                    "PostgreSQL rejected authentication for this database user.",
                )
            } else {
                diagnostic(
                    ProfileCheckStatus::Error,
                    "PostgreSQL rejected the connection.",
                )
            };
            check.sqlstate = Some(sqlstate);
            check
        }
        Error::Tls => diagnostic(
            ProfileCheckStatus::TlsError,
            "The TLS handshake failed. Verify the database hostname and trusted certificate authorities.",
        ),
        _ => diagnostic(
            ProfileCheckStatus::Unavailable,
            "The database session could not be opened. Check the endpoint, authentication and route.",
        ),
    }
}

pub enum KeyProfileError {
    Invalid(&'static str),
    CredentialRequired,
    Route(Box<ProfileCheck>),
    Driver(datastratum_keyvalue::Error),
}

impl KeyProfileError {
    pub fn code(&self) -> Option<String> {
        match self {
            Self::Driver(datastratum_keyvalue::Error::Server { code, .. }) => Some(code.clone()),
            _ => None,
        }
    }

    pub fn diagnostic(self) -> ProfileCheck {
        match self {
            Self::Driver(error) => key_diagnostic(error),
            Self::CredentialRequired => diagnostic(
                ProfileCheckStatus::AuthError,
                "Use native entry to attach a credential for this target.",
            ),
            Self::Invalid(message) => diagnostic(ProfileCheckStatus::Error, message),
            Self::Route(check) => *check,
        }
    }
}

fn key_diagnostic(cause: datastratum_keyvalue::Error) -> ProfileCheck {
    use ProfileCheckStatus::*;
    use datastratum_keyvalue::Error as KeyError;
    match cause {
        KeyError::Tls => diagnostic(
            TlsError,
            "TLS verification failed. Check the hostname and selected certificate authority.",
        ),
        KeyError::EngineMismatch => diagnostic(
            Error,
            "Configured engine mismatch. The server identified a different engine.",
        ),
        KeyError::Server {
            command: "AUTH",
            code,
        } => diagnostic(
            AuthError,
            &format!("ACL authentication rejected ({code}). Check the ACL user and credential."),
        ),
        KeyError::Server { code, .. } if code == "NOAUTH" => diagnostic(
            AuthError,
            "The server requires ACL authentication (NOAUTH).",
        ),
        KeyError::Server {
            command: "SELECT",
            code,
        } if code == "NOPERM" => diagnostic(
            Error,
            "SELECT permission denied (NOPERM). The connection closed.",
        ),
        KeyError::Server {
            command: "SELECT",
            code,
        } => diagnostic(
            Error,
            &format!("Logical database rejected ({code}). The connection closed."),
        ),
        KeyError::Server { command, code } => diagnostic(
            Error,
            &format!("{command} returned {code}. The connection closed."),
        ),
        KeyError::Connection | KeyError::TimedOut => diagnostic(Unavailable, &cause.to_string()),
        _ => diagnostic(Error, &cause.to_string()),
    }
}
