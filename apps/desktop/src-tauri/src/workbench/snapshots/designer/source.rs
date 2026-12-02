use super::{
    Baseline, DesignerError, DesignerSource, Kind, LiveDatabase, Plan, Result, Workbench, designer,
    native, problem, stale,
};
use crate::workbench::{State, editors::EditorSource};
use datastratum_postgres::{TransactionStatus, administration::Identity};
use sha2::{Digest, Sha256};

pub(super) struct Bound {
    pub owner: String,
    connector: EditorSource,
    identity: Identity,
    server: String,
}
fn checked<'a>(
    state: &'a mut State,
    s: &DesignerSource,
) -> Result<&'a mut crate::workbench::Connected> {
    let State::Connected(c) = state else {
        return Err(stale());
    };
    if c.target.connection_id != s.connection_id
        || c.target.connection_revision != s.connection_revision
        || c.target.session_id != s.session_id
        || c.target.database != s.database
        || c.metadata.transaction_status() != TransactionStatus::Idle
    {
        return Err(stale());
    }
    Ok(c)
}
pub(super) async fn check_selection(workbench: &Workbench, s: &DesignerSource) -> Result<()> {
    let mut state = workbench.state.lock().await;
    workbench
        .check_saved_source(&mut state)
        .await
        .map_err(|_| stale())?;
    checked(&mut state, s)?;
    Ok(())
}
pub(super) async fn bind(workbench: &Workbench, s: &DesignerSource) -> Result<Bound> {
    for id in [&s.schema, &s.table] {
        super::super::identifier(id)
            .map_err(|_| problem(Kind::Invalid, "Invalid PostgreSQL table identifier."))?;
    }
    let mut state = workbench.state.lock().await;
    workbench
        .check_saved_source(&mut state)
        .await
        .map_err(|_| stale())?;
    let c = checked(&mut state, s)?;
    let i = c
        .metadata
        .administration_identity()
        .await
        .map_err(|e| DesignerError {
            kind: Kind::Unavailable,
            message: e.message,
            sqlstate: e.sqlstate,
        })?;
    let origin = c
        .metadata
        .snapshot_origin()
        .await
        .map_err(super::super::metadata_error)
        .map_err(|e| DesignerError {
            kind: Kind::Unavailable,
            message: e.message,
            sqlstate: e.sqlstate,
        })?;
    if i.database != s.database || origin.database_oid != i.database_oid || origin.role != i.role {
        return Err(stale());
    }
    let t = &c.target;
    let key = serde_json::to_vec(&(
        if t.environment_launched {
            None
        } else {
            Some(&t.connection_id)
        },
        t.connection_revision,
        &t.host,
        t.port,
        &s.database,
        &s.schema,
        &s.table,
        &i.login,
        &i.role,
    ))
    .map_err(|_| stale())?;
    let result = Bound {
        owner: format!("{:x}", Sha256::digest(key)),
        connector: c.editors.source.clone(),
        identity: i,
        server: origin.server,
    };
    workbench
        .check_saved_source(&mut state)
        .await
        .map_err(|_| stale())?;
    checked(&mut state, s)?;
    Ok(result)
}
impl Bound {
    pub async fn open(&self) -> Result<LiveDatabase> {
        self.connector
            .open_with_diagnostic()
            .await
            .map_err(|e| DesignerError {
                kind: if e
                    .sqlstate
                    .as_deref()
                    .is_some_and(|s| s == "42501" || s.starts_with("28"))
                {
                    Kind::Denied
                } else {
                    Kind::Unavailable
                },
                message: "The dedicated PostgreSQL connection could not be opened.".into(),
                sqlstate: e.sqlstate,
            })
    }
    pub fn matches(&self, b: &Baseline) -> Result<()> {
        let i = &self.identity;
        if self.server != b.server
            || i.database_oid != b.database_oid
            || i.database != b.database
            || i.login_oid != b.login_oid
            || i.login != b.login
            || i.role_oid != b.role_oid
            || i.role != b.role
            || i.server_start != b.server_start
        {
            return Err(stale());
        }
        Ok(())
    }
    pub async fn current(&self, workbench: &Workbench, s: &DesignerSource) -> Result<()> {
        let current = bind(workbench, s).await?;
        if self.identity != current.identity
            || self.server != current.server
            || self.owner != current.owner
        {
            return Err(stale());
        }
        Ok(())
    }
    pub async fn check_receipt(&self, reader: &mut LiveDatabase, plan: &Plan) -> Result<()> {
        let b = &plan.baseline;
        let current = designer::authority(&mut reader.session, &b.schema, &b.table)
            .await
            .map_err(native)?;
        self.matches(&current)?;
        if !b.same_verification_target(&current) {
            return Err(stale());
        }
        Ok(())
    }
}
