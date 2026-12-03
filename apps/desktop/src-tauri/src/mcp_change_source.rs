//! Local authority for one cell the operator selected in an open PostgreSQL grid.
use crate::{
    ai_context::source::Source,
    profile_network::LiveDatabase,
    profiles::{Profiles, id},
    workbench::Workbench,
};
use datastratum_core::McpChangeScope;
use datastratum_postgres::row_proposal::{self, Guard, Observation};
use std::{ops::Deref, time::Duration};

type Result<T> = std::result::Result<T, String>;
const CHANGED: &str = "The selected cell, connection or writer changed. Select the cell again.";
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ChangeSource {
    source: Source,
    pub guard: Guard,
}

impl Deref for ChangeSource {
    type Target = Source;
    fn deref(&self) -> &Source {
        &self.source
    }
}

/// Writes are limited to saved Staging connections that were not launched ad hoc.
pub(crate) fn writable_environment(source: &Source) -> bool {
    source.target.environment == "Staging" && !source.target.environment_launched
}

impl ChangeSource {
    pub(crate) async fn capture(
        w: &Workbench,
        p: &Profiles,
        session: &str,
        tab: &str,
        row: &str,
        column: i16,
        scope_id: &str,
    ) -> Result<(Self, McpChangeScope)> {
        tokio::time::timeout(DEADLINE, async {
            let source = Source::capture(w, p, session).await?;
            if !writable_environment(&source) {
                return Err("Select a cell on a saved PostgreSQL Staging connection.".into());
            }
            let tab = w.table(id(session)?, id(tab)?).await?;
            if tab.export_connection() != (source.owner, source.target.connection_revision) {
                return Err(CHANGED.into());
            }
            let selected = tab
                .proposal_cell(id(row)?, column)
                .await
                .map_err(|e| e.to_string())?;
            let mut live = source.connect(p).await?;
            let guard =
                row_proposal::capture(&mut live.session, &source.native, &selected.cell).await?;
            if guard.expected != selected.expected
                || guard.key_attnum != selected.key_attnum
                || guard.field_attnum != column
                || guard.table_oid != selected.identity.table_oid
                || guard.xmin.to_string() != selected.identity.xmin
                || guard.next_xmin_cycle.to_string() != selected.identity.next_xmin_cycle
            {
                return Err(CHANGED.into());
            }
            source.check(w, p).await?;
            let scope = McpChangeScope {
                id: scope_id.into(),
                connection_id: source.owner.to_string(),
                connection_name: source.target.connection_name.clone(),
                connection_revision: source.target.connection_revision,
                database: source.native.database.clone(),
                schema: guard.cell.schema.clone(),
                table: guard.cell.table.clone(),
                key_column: guard.cell.key_column.clone(),
                key_value: guard.cell.key.to_string(),
                column: guard.cell.column.clone(),
                expected: guard.expected.clone(),
                writer: row_proposal::ROLE.into(),
                relation_oid: guard.table_oid.to_string(),
                xmin: guard.xmin.to_string(),
                wrap_boundary: guard.next_xmin_cycle.to_string(),
                sql: guard.sql(),
            };
            Ok((Self { source, guard }, scope))
        })
        .await
        .map_err(|_| "Checking the selected cell exceeded five seconds.")?
    }

    /// A grant covers exactly what the operator saw before giving consent.
    pub(crate) async fn recheck_scope(&self, w: &Workbench, p: &Profiles) -> Result<()> {
        tokio::time::timeout(DEADLINE, async {
            let mut live = self.connect_writer(w, p).await?;
            if row_proposal::capture(&mut live.session, &self.native, &self.guard.cell).await?
                != self.guard
            {
                return Err(CHANGED.into());
            }
            self.check(w, p).await
        })
        .await
        .map_err(|_| "Checking the proposal scope exceeded five seconds.")?
    }

    pub(crate) async fn connect_writer(&self, w: &Workbench, p: &Profiles) -> Result<LiveDatabase> {
        if !writable_environment(&self.source) {
            return Err(CHANGED.into());
        }
        self.source.check(w, p).await?;
        self.source.connect(p).await
    }

    /// Check PostgreSQL authority just before admission. The write transaction itself
    /// compares row versions so a concurrent edit can receive a conflict receipt.
    pub(crate) async fn check_writer_authority(&self, w: &Workbench, p: &Profiles) -> Result<()> {
        tokio::time::timeout(DEADLINE, async {
            let mut live = self.connect_writer(w, p).await?;
            row_proposal::check_authority(&mut live.session, &self.native, &self.guard).await?;
            self.check(w, p).await
        })
        .await
        .map_err(|_| "Checking the staging writer exceeded five seconds.")?
    }

    pub(crate) async fn verify(&self, p: &Profiles, writer_key: i64) -> Result<Observation> {
        tokio::time::timeout(DEADLINE, async {
            self.source.check_profile(p)?;
            let mut live = self.source.connect(p).await?;
            let value = row_proposal::verify(
                &mut live.session,
                &self.source.native,
                &self.guard,
                writer_key,
            )
            .await?;
            self.source.check_profile(p)?;
            Ok(value)
        })
        .await
        .map_err(|_| "Fresh-session verification exceeded five seconds.")?
    }
}
