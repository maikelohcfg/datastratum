//! A native host may explicitly opt into connection settings inherited from
//! its launcher. Credentials and certificate paths stay on the native side.

use datastratum_postgres::{Config, Session};
use std::{env, fs, time::Duration};
use thiserror::Error;

#[derive(Clone, Copy)]
pub enum ConnectionMode {
    VerifiedTls,
    #[cfg(feature = "fixtures")]
    LoopbackFixture,
}

/// Displayable endpoint information. Credentials and connection strings have
/// no field in this representation.
pub struct Endpoint {
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Error)]
pub enum ConnectError {
    #[error("{0} is required for this explicit PostgreSQL connection")]
    Missing(&'static str),
    #[error("PGHOST must be a single TCP hostname or IP address")]
    Host,
    #[error("PGHOSTADDR must be an IP address")]
    HostAddress,
    #[error("PGPORT must be a valid nonzero TCP port")]
    Port,
    #[error("could not read the configured PostgreSQL CA certificate")]
    CaFile,
    #[error(transparent)]
    Database(#[from] datastratum_postgres::Error),
}

pub async fn connect_from_environment(
    mode: ConnectionMode,
) -> Result<(Session, Endpoint), ConnectError> {
    let required = |key| {
        env::var(key)
            .ok()
            .filter(|value| !value.is_empty())
            .ok_or(ConnectError::Missing(key))
    };
    let host = required("PGHOST")?;
    if host.len() > 253
        || !host
            .chars()
            .all(|c| c.is_alphanumeric() || ".:-_".contains(c))
    {
        return Err(ConnectError::Host);
    }
    let port = env::var("PGPORT")
        .unwrap_or_else(|_| "5432".into())
        .parse::<u16>()
        .ok()
        .filter(|n| *n != 0)
        .ok_or(ConnectError::Port)?;
    let mut cfg = Config::new();
    cfg.host(&host)
        .port(port)
        .user(required("PGUSER")?)
        .dbname(required("PGDATABASE")?)
        .connect_timeout(Duration::from_secs(5));
    if let Ok(address) = env::var("PGHOSTADDR") {
        cfg.hostaddr(address.parse().map_err(|_| ConnectError::HostAddress)?);
    }
    if let Ok(password) = env::var("PGPASSWORD") {
        cfg.password(password);
    }
    let session = match mode {
        ConnectionMode::VerifiedTls => {
            let ca = env::var_os("PGSSLROOTCERT")
                .map(fs::read)
                .transpose()
                .map_err(|_| ConnectError::CaFile)?;
            Session::connect(cfg, ca.as_deref()).await?
        }
        #[cfg(feature = "fixtures")]
        ConnectionMode::LoopbackFixture => Session::connect_loopback_fixture(cfg).await?,
    };
    Ok((session, Endpoint { host, port }))
}
