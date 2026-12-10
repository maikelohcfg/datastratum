use super::{Material, diagnostic};
use datastratum_core::{ProfileCheck, ProfileCheckStatus};
use datastratum_sqlserver::{Connect, Error, Kind, Session};
use std::sync::Arc;

impl Material {
    pub(crate) async fn connect_sqlserver(self) -> Result<Session, ProfileCheck> {
        let invalid = || {
            diagnostic(
                ProfileCheckStatus::Error,
                "Invalid SQL Server profile settings.",
            )
        };
        datastratum_profiles::validate(&self.fields).map_err(|_| invalid())?;
        if self.fields.sqlserver.is_none() {
            return Err(invalid());
        }
        let route = self.route().await?;
        let password = self
            .password()
            .map_err(|check| *check)?
            .and_then(|password| std::str::from_utf8(password).ok())
            .ok_or_else(|| {
                diagnostic(
                    ProfileCheckStatus::AuthError,
                    "The native SQL Server credential is not valid text.",
                )
            })?;
        let host = datastratum_profiles::canonical_host(&self.fields.host).ok_or_else(invalid)?;
        let uses_tls = self.fields.uses_tls();
        let connection = Connect {
            host,
            port: self.fields.port,
            database: self.fields.initial_database().to_owned(),
            password: password.to_owned(),
            user: self.fields.username,
            ca_pem: self.ca,
        };
        Session::connect_saved(
            connection,
            route.map(|route| route as Arc<dyn datastratum_ssh::Route>),
            uses_tls,
        )
        .await
        .map_err(failure)
    }
}

fn failure(error: Error) -> ProfileCheck {
    use ProfileCheckStatus::{AuthError, TlsError, Unavailable};
    let (status, message) = match (error.kind, error.number) {
        (Kind::Server, Some(18452 | 18456 | 18470 | 18487 | 18488)) => (
            AuthError,
            "SQL Server rejected authentication for this SQL login.",
        ),
        (Kind::Server, Some(4060 | 916)) => (
            ProfileCheckStatus::Error,
            "SQL Server denied access to the selected database.",
        ),
        (Kind::Tls, _) => (
            TlsError,
            "SQL Server TLS verification failed. Check the database hostname and trusted certificate authority. A server can require encryption when Plain text is selected.",
        ),
        (Kind::Connection | Kind::TimedOut | Kind::Closed, _) => (
            Unavailable,
            "The SQL Server session could not be opened. Check the endpoint and network.",
        ),
        (Kind::TargetChanged, _) => (
            ProfileCheckStatus::Error,
            "SQL Server opened a different database.",
        ),
        _ => (
            ProfileCheckStatus::Error,
            "SQL Server rejected the connection request.",
        ),
    };
    let mut result = diagnostic(status, message);
    result.server_code = error.number.and_then(|number| i32::try_from(number).ok());
    result
}

pub(crate) fn transport(session: &Session, ssh: bool) -> &'static str {
    match (session.encrypted(), ssh) {
        (true, false) => "verified TLS",
        (true, true) => "verified TLS through the pinned SSH route",
        (false, false) => "unencrypted TCP",
        (false, true) => "the pinned SSH route without database TLS",
    }
}

pub(crate) async fn test(material: Material) -> ProfileCheck {
    let ssh = material.fields.ssh.is_some();
    let session = match material.connect_sqlserver().await {
        Ok(session) => session,
        Err(check) => return check,
    };
    let transport = transport(&session, ssh);
    let version = session.identity().version.clone();
    match session.close().await {
        Ok(()) => diagnostic(
            ProfileCheckStatus::Ok,
            &format!("SQL Server {version} connected over {transport}. The test session closed."),
        ),
        Err(_) => diagnostic(
            ProfileCheckStatus::Unavailable,
            "The SQL Server test session did not confirm closure.",
        ),
    }
}
