//! Native proof for an approved workspace handoff to a server policy member.
use super::{
    CatalogBinding, STALE, Source, Workspaces, bind,
    databases::{DatabaseIdentity, ServerOrigin},
};
use crate::workspaces::Workspace;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

impl CatalogBinding {
    /// Prove that the actual open destination is the reviewed database before
    /// allowing a handoff. Publication must still lock both bindings with
    /// `with_authorities` to exclude local workspace and profile changes.
    pub(crate) async fn handoff_target(
        &self,
        workspaces: &Workspaces,
        workspace: Uuid,
        session: &str,
    ) -> Result<CatalogBinding, String> {
        self.check(workspaces).await?;
        if self.member.is_none() {
            if self.server.is_some() || self.workspace != workspace || self.session != session {
                return Err(STALE.into());
            }
            return Ok(self.clone());
        }
        let original = workspaces
            .get_for(&self.owner, self.workspace)
            .ok_or(STALE)?;
        let target = workspaces.get_for(&self.owner, workspace).ok_or(STALE)?;
        let owner = (
            Uuid::parse_str(&self.connection_id).map_err(|_| STALE)?,
            self.revision,
        );
        if original.is_database_target()
            || !workspaces.database_session_current(&original, &self.session, owner)
            || !workspaces.database_session_current(&target, session, owner)
        {
            return Err(STALE.into());
        }
        let same_workspace = workspace == self.workspace;
        if same_workspace {
            if session != self.session {
                return Err(STALE.into());
            }
        } else if !target.is_database_child_of(self.workspace, owner, &self.database) {
            return Err(STALE.into());
        }

        let mut destination = bind(workspaces, &self.owner, workspace, session).await?;
        if destination.connection_id != self.connection_id
            || destination.revision != self.revision
            || destination.authority != self.authority
            || destination.engine != self.engine
            || destination.database != self.database
        {
            return Err(STALE.into());
        }
        tokio::time::timeout(Duration::from_secs(20), async {
            self.verify_open_destination(workspaces, &original, &target, &mut destination)
                .await
        })
        .await
        .map_err(|_| "The opened database could not be verified before the handoff.")??;
        self.check(workspaces).await?;
        destination.check(workspaces).await?;
        Ok(destination)
    }

    async fn verify_open_destination(
        &self,
        workspaces: &Workspaces,
        original: &Workspace,
        target: &Workspace,
        destination: &mut Self,
    ) -> Result<(), String> {
        let same_workspace = original.key() == target.key();
        let member = self.member.as_ref().ok_or(STALE)?;
        let origin = self.server.as_deref().ok_or(STALE)?;
        let database = Some(self.database.as_str());
        match (&self.source, &destination.source, origin, member) {
            (
                Source::Postgres(..),
                Source::Postgres(selected, _),
                ServerOrigin::Postgres(..),
                DatabaseIdentity::Postgres { oid, is_template },
            ) => {
                let expected = self
                    .postgres_member_identity(workspaces)
                    .await?
                    .ok_or(STALE)?;
                let (generation, identity, found) = target
                    .workbench
                    .ai_postgres_databases(selected, database)
                    .await?;
                if identity != expected
                    || !matches!(found.as_slice(), [row]
                    if row.name == self.database && row.oid == *oid && row.is_template == *is_template)
                {
                    return Err(STALE.into());
                }
                // The Explorer may retire and reopen PostgreSQL's catalog while
                // preserving its logical session ID. Lock this native generation.
                destination.server = Some(Arc::new(ServerOrigin::Postgres(generation, identity)));
                destination.member = Some(member.clone());
            }
            (
                Source::Mysql(_, _, report, authority),
                Source::Mysql(selected, _, observed, login),
                ServerOrigin::Mysql,
                DatabaseIdentity::Name,
            ) => {
                if observed.family != report.family
                    || observed.version != report.version
                    || observed.comment != report.comment
                    || observed.database.as_deref() != database
                    || !login.same_server_reader(authority)
                {
                    return Err(STALE.into());
                }
                if !same_workspace {
                    self.confirm_mysql_reader(workspaces).await?;
                }
                let found = target
                    .workbench
                    .ai_mysql_databases(selected, login, database)
                    .await?;
                if found.as_slice() != std::slice::from_ref(&self.database) {
                    return Err(STALE.into());
                }
            }
            (
                Source::SqlServer(saved),
                Source::SqlServer(selected),
                ServerOrigin::SqlServer(expected),
                DatabaseIdentity::SqlServer(member),
            ) => {
                if !same_workspace
                    && &original.workbench.ai_sqlserver_scope(saved, None).await?.0 != expected
                {
                    return Err(STALE.into());
                }
                let (server, found) = target
                    .workbench
                    .ai_sqlserver_scope(selected, Some(database))
                    .await?;
                if &server != expected || found.as_slice() != std::slice::from_ref(member) {
                    return Err(STALE.into());
                }
            }
            (
                Source::Mongo(_, _, native),
                Source::Mongo(_, _, selected),
                ServerOrigin::Mongo(expected),
                DatabaseIdentity::Name,
            ) => {
                if !same_workspace
                    && &original
                        .mongo
                        .ai_server_scope(&self.session, *native, None)
                        .await?
                        .0
                        != expected
                {
                    return Err(STALE.into());
                }
                let (server, found) = target
                    .mongo
                    .ai_server_scope(&destination.session, *selected, Some(database))
                    .await?;
                if &server != expected || found.as_slice() != std::slice::from_ref(&self.database) {
                    return Err(STALE.into());
                }
            }
            (
                Source::Key(_, _, keyspace),
                Source::Key(_, _, selected),
                ServerOrigin::Key,
                DatabaseIdentity::Key(index),
            ) => {
                keyspace
                    .confirm_handoff(selected, *index)
                    .await
                    .map_err(|_| STALE)?;
            }
            _ => return Err(STALE.into()),
        }
        Ok(())
    }
}
