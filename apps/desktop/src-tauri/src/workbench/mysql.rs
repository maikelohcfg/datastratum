use super::{Profiles, State, Workbench};
use crate::{activity::journal, profile_network::mysql::identity};
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    MysqlIdentityState, ProfileEnvironment, ProfileFields, WorkbenchContext, WorkbenchTarget,
};
use datastratum_mysql::MysqlConnection;
use uuid::Uuid;

pub(super) struct MysqlSession {
    pub(super) client: MysqlConnection,
    pub(super) target: WorkbenchTarget,
    pub(super) owner: (Uuid, u32),
    pub(super) profiles: Profiles,
    pub(super) audit: ReadActivity,
    pub(super) editors: super::mysql_editors::MysqlEditors,
    pub(super) tables: super::mysql_tables::Tables,
    pub(super) catalog: Option<super::catalog::ListedObjects>,
    pub(super) explorer_catalog: Option<super::catalog::ListedObjects>,
}

impl MysqlSession {
    pub(super) async fn close(mut self) -> Result<(), String> {
        self.tables.retire_all();
        let (editors, tables) = tokio::join!(self.editors.close_all(), self.tables.close_all());
        let (socket, lease) = tokio::join!(self.client.close(), self.audit.close());
        socket.map_err(|_| "The database session did not confirm closure.")?;
        editors?;
        tables?;
        lease.map_err(|_| "The local database session could not be retired.".into())
    }
}

impl Workbench {
    pub(crate) async fn connect_mysql(
        &self,
        client: MysqlConnection,
        owner: (Uuid, u32),
        fields: ProfileFields,
        profiles: &Profiles,
    ) -> Result<WorkbenchContext, String> {
        let mut state = self.state.lock().await;
        if matches!(
            *state,
            State::Connected(_)
                | State::Mysql(_)
                | State::SqlServer(_)
                | State::Sqlite(_)
                | State::Duckdb(_)
                | State::Analytics(_)
                | State::Pending
        ) {
            let _ = client.close().await;
            return Err("Disconnect the active database session first.".into());
        }
        let preparation = async {
            let family = fields
                .mysql
                .as_ref()
                .ok_or("Expected a MySQL or MariaDB profile.")?
                .engine;
            let host = datastratum_profiles::canonical_host(&fields.host)
                .ok_or("Invalid database host.")?;
            let activity = journal(profiles.directory()).await?;
            let audit = ReadActivity::open(activity, owner.0, owner.1)
                .await
                .map_err(|_| "Could not register the local database session.")?;
            Ok((family, host, audit))
        }
        .await;
        let (family, host, audit) = match preparation {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = client.close().await;
                return Err(error);
            }
        };
        let report = client.report();
        crate::usage_statistics::connected(
            match family {
                datastratum_core::MysqlProfileEngine::Mysql => datastratum_core::UsageEngine::Mysql,
                datastratum_core::MysqlProfileEngine::Mariadb => {
                    datastratum_core::UsageEngine::Mariadb
                }
            },
            Some(&report.version),
        );
        let target = WorkbenchTarget {
            connection_id: owner.0.to_string(),
            connection_revision: owner.1,
            environment_launched: false,
            session_id: audit.session_id().to_string(),
            connection_name: fields.name,
            environment: match fields.environment {
                ProfileEnvironment::Development => "Development",
                ProfileEnvironment::Staging => "Staging",
                ProfileEnvironment::Production => "Production",
            }
            .into(),
            database: fields.database,
            schema: String::new(),
            host,
            port: fields.port,
            engine: format!("{} {}", family.label(), report.version),
            transaction: "Idle".into(),
            key_username: None,
            mysql_username: Some(fields.username),
            mysql_identity: Some(identity(MysqlIdentityState::Reported, Some(report))),
        };
        let session = MysqlSession {
            client,
            target: target.clone(),
            owner,
            profiles: profiles.clone(),
            audit,
            catalog: None,
            explorer_catalog: None,
            tables: Default::default(),
            editors: Default::default(),
        };
        if let Err(stale) = profiles.run(move |r| r.check_revision(owner)).await {
            let _ = session.close().await;
            return Err(stale);
        }
        self.duck_choices.lock().await.reset();
        self.mysql_mariadb.store(
            target
                .mysql_identity
                .as_ref()
                .and_then(|identity| identity.family)
                == Some(datastratum_core::MysqlProfileEngine::Mariadb),
            std::sync::atomic::Ordering::Relaxed,
        );
        *state = State::Mysql(Box::new(session));
        Ok(WorkbenchContext::Connected {
            target: Box::new(target),
        })
    }
}

impl Workbench {
    /// MySQL or MariaDB, as the server last connected reported it, for usage statistics.
    /// It takes no lock, so recording an event never waits on database work.
    pub(crate) fn mysql_usage_engine(&self) -> datastratum_core::UsageEngine {
        if self
            .mysql_mariadb
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            datastratum_core::UsageEngine::Mariadb
        } else {
            datastratum_core::UsageEngine::Mysql
        }
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;
    use std::time::Duration;

    /// Recording an event never waits for the workbench state lock, which database work
    /// holds: the engine family is read while another task holds that lock.
    #[tokio::test]
    async fn the_usage_engine_never_waits_for_the_state_lock() {
        let workbench = Workbench::new(None);
        let held = workbench.state.lock().await;
        let engine = tokio::time::timeout(Duration::from_millis(500), async {
            workbench.mysql_usage_engine()
        })
        .await;
        assert_eq!(engine, Ok(datastratum_core::UsageEngine::Mysql));
        // A MariaDB server's report is carried from the connection, not read from the state.
        workbench
            .mysql_mariadb
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            workbench.mysql_usage_engine(),
            datastratum_core::UsageEngine::Mariadb
        );
        drop(held);
    }
}
