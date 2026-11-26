use crate::tunnel::{self, Tunnel};
use datastratum_core::{ProfileCheck, ProfileCheckStatus, ProfileFields};
use datastratum_credentials::SecretValue;
use datastratum_postgres::{Config, Error, Session};
use std::{net::Ipv4Addr, time::Duration};

pub struct Material {
    pub fields: ProfileFields,
    pub secret: Option<SecretValue>,
    pub pinned: Option<String>,
    pub mongo_ca: Option<Vec<u8>>,
}

pub struct LiveDatabase {
    pub session: Session,
    pub tunnel: Option<Tunnel>,
}

pub fn diagnostic(status: ProfileCheckStatus, message: &str) -> ProfileCheck {
    ProfileCheck {
        status,
        message: message.into(),
        sqlstate: None,
        server_code: None,
        presented_fingerprint: None,
        pinned_fingerprint: None,
    }
}

impl Material {
    pub async fn connect_mongo(
        self,
        owner: (uuid::Uuid, u32),
    ) -> Result<datastratum_application::mongo::MongoConnection, ProfileCheck> {
        use datastratum_application::mongo::MongoConnection;
        let client = tokio::task::spawn_blocking(move || {
            let host = datastratum_profiles::canonical_host(&self.fields.host)
                .ok_or_else(|| diagnostic(ProfileCheckStatus::Error, "Invalid MongoDB host."))?;
            let password = self
                .secret
                .as_ref()
                .and_then(|secret| std::str::from_utf8(secret.expose()).ok())
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    diagnostic(
                        ProfileCheckStatus::AuthError,
                        "Use native entry to attach a credential for this MongoDB target.",
                    )
                })?;
            MongoConnection::from_profile(
                &self.fields,
                host,
                password,
                self.mongo_ca.as_deref(),
                owner,
            )
            .map_err(mongo_diagnostic)
        })
        .await
        .map_err(|_| {
            diagnostic(
                ProfileCheckStatus::Unavailable,
                "The native MongoDB connection worker stopped.",
            )
        })??;
        if let Err(cause) = client.verify().await {
            let _ = client.close().await;
            return Err(mongo_diagnostic(cause));
        }
        Ok(client)
    }

    pub async fn connect(self, ca: Option<&[u8]>) -> Result<LiveDatabase, ProfileCheck> {
        use ProfileCheckStatus::*;
        if self.fields.mongo.is_some() {
            return Err(diagnostic(
                Error,
                "This profile requires a MongoDB connection.",
            ));
        }
        let mut config = Config::new();
        let host = datastratum_profiles::canonical_host(&self.fields.host)
            .ok_or_else(|| diagnostic(Error, "Invalid database host."))?;
        config
            .host(host)
            .dbname(&self.fields.database)
            .user(&self.fields.username)
            .connect_timeout(Duration::from_secs(6));
        let tunnel = if let Some(bastion) = &self.fields.ssh {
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
                return Result::Err(check);
            }
            let tunnel = Tunnel::open(&self.fields, bastion, &presented)
                .await
                .map_err(|e| diagnostic(Unavailable, e))?;
            config
                .hostaddr(Ipv4Addr::LOCALHOST.into())
                .port(tunnel.port);
            Some(tunnel)
        } else {
            config.port(self.fields.port);
            None
        };
        if let Some(secret) = &self.secret {
            config.password(secret.expose());
        }
        let session = Session::connect(config, ca).await.map_err(pg_diagnostic)?;
        Result::Ok(LiveDatabase { session, tunnel })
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
            "A verified MongoDB connection could not be opened. Check the endpoint and network.",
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
            "A verified database session could not be opened. Check the endpoint, authentication and route.",
        ),
    }
}
