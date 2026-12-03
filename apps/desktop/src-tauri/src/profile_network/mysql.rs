use super::{Material, diagnostic};
use datastratum_core::{
    MysqlIdentityState, MysqlProfileEngine, MysqlProfileIdentity, ProfileCheck, ProfileCheckStatus,
};
use datastratum_mysql::{Error, Failure, Family, MysqlConnection, Packets, Report};

pub(crate) fn identity(
    state: MysqlIdentityState,
    report: Option<&Report>,
) -> Box<MysqlProfileIdentity> {
    Box::new(MysqlProfileIdentity {
        state,
        family: report.and_then(|r| r.family).map(|f| match f {
            Family::Mysql => MysqlProfileEngine::Mysql,
            Family::Mariadb => MysqlProfileEngine::Mariadb,
        }),
        version: report.map(|r| r.version.clone()),
        comment: report.map(|r| r.comment.clone()),
        database: report.and_then(|r| r.database.clone()),
    })
}

fn failure(error: Error) -> ProfileCheck {
    use Failure::*;
    let status = match error.kind {
        Authentication => ProfileCheckStatus::AuthError,
        Tls => ProfileCheckStatus::TlsError,
        Connection | Unavailable => ProfileCheckStatus::Unavailable,
        _ => ProfileCheckStatus::Error,
    };
    let state = match error.kind {
        Unavailable => Some(MysqlIdentityState::Unavailable),
        Mismatch => Some(MysqlIdentityState::Mismatch),
        Unknown => Some(MysqlIdentityState::Unknown),
        Conflicting => Some(MysqlIdentityState::Conflicting),
        DatabaseMismatch => Some(MysqlIdentityState::DatabaseMismatch),
        _ => None,
    };
    let mut check = diagnostic(status, &error.to_string());
    check.mysql_identity = state.map(|state| identity(state, error.report.as_ref()));
    check.server_code = error.code.map(i32::from);
    check.sqlstate = error.sqlstate;
    check
}

impl Material {
    pub(crate) async fn connect_mysql(self) -> Result<MysqlConnection, ProfileCheck> {
        self.open_mysql(Packets::Session).await
    }

    pub(crate) async fn connect_mysql_editor(self) -> Result<MysqlConnection, ProfileCheck> {
        self.open_mysql(Packets::Editor).await
    }

    /// A dedicated connection for one restricted read of client-submitted SQL.
    pub(crate) async fn connect_mysql_restricted(self) -> Result<MysqlConnection, ProfileCheck> {
        self.open_mysql(Packets::RestrictedRead).await
    }

    async fn open_mysql(self, packets: Packets) -> Result<MysqlConnection, ProfileCheck> {
        let invalid = || {
            diagnostic(
                ProfileCheckStatus::Error,
                "Invalid database profile settings.",
            )
        };
        datastratum_profiles::validate(&self.fields).map_err(|_| invalid())?;
        let family = match self.fields.mysql.as_ref().ok_or_else(invalid)?.engine {
            MysqlProfileEngine::Mysql => Family::Mysql,
            MysqlProfileEngine::Mariadb => Family::Mariadb,
        };
        let host = datastratum_profiles::canonical_host(&self.fields.host).ok_or_else(invalid)?;
        // Query tabs, Data tabs and cancellation each open their own MySQL
        // connection. Each saved-profile session owns one forward; its
        // connections and control connections all dial that forward.
        let forward = match self.route().await? {
            Some(route) => Some(std::sync::Arc::new(
                datastratum_ssh::Forward::plain(route).await.map_err(|_| {
                    diagnostic(
                        ProfileCheckStatus::Unavailable,
                        "Could not open the private SSH route for this database.",
                    )
                })?,
            )),
            None => None,
        };
        let password = self
            .secret
            .as_ref()
            .filter(|s| !s.expose().is_empty())
            .ok_or_else(|| {
                diagnostic(
                    ProfileCheckStatus::AuthError,
                    "Use native entry to attach a credential for this target.",
                )
            })?;
        let fields = &self.fields;
        MysqlConnection::connect_via(
            family,
            &host,
            fields.port,
            &fields.database,
            &fields.username,
            password.expose(),
            self.ca.as_deref(),
            forward,
            packets,
        )
        .await
        .map_err(failure)
    }
}

pub(crate) async fn test(material: Material) -> ProfileCheck {
    match material.connect_mysql().await {
        Ok(client) => {
            let observed = identity(MysqlIdentityState::Reported, Some(client.report()));
            if client.close().await.is_err() {
                return diagnostic(
                    ProfileCheckStatus::Unavailable,
                    "The test session did not confirm closure.",
                );
            }
            let mut check = diagnostic(
                ProfileCheckStatus::Ok,
                "The verified test connection succeeded and its session closed.",
            );
            check.mysql_identity = Some(observed);
            check
        }
        Err(check) => check,
    }
}
