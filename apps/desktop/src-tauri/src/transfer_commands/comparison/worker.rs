use super::{
    Engine, Error, Job, Phase, Profiles, Result, Workbench, desktop,
    merge::{Counts, next_sides},
};
use datastratum_core::{CustomerCompareResult, ProfileCheck, TransferCustomer};
use datastratum_mysql::{TableError, comparison as my};
use datastratum_postgres::{comparison as pg, transfer::TransferError};
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio::sync::watch;

fn pg_error(e: TransferError) -> Error {
    Error {
        engine: Engine::Postgresql,
        message: e.message,
        sqlstate: e.sqlstate,
        native_code: None,
    }
}
fn my_error(e: TableError) -> Error {
    Error {
        engine: Engine::Mysql,
        message: e.to_string(),
        native_code: e.code.map(i32::from),
        sqlstate: e.sqlstate,
    }
}
fn connect_error(e: ProfileCheck, engine: Engine) -> Error {
    Error {
        engine,
        message: "The dedicated database connection could not be opened.".into(),
        native_code: e.server_code,
        sqlstate: e.sqlstate,
    }
}

pub(super) async fn run(
    job: &Arc<Job>,
    workbench: &Workbench,
    profiles: &Profiles,
    mut cancel: watch::Receiver<bool>,
) {
    let outcome = tokio::select! {
        biased;
        _ = cancel.wait_for(|v|*v)=>return,
        v=tokio::time::timeout(Duration::from_secs(600),compare(job,workbench,profiles))=>v.unwrap_or_else(|_|Err(desktop("The comparison exceeded its time limit. Start a new comparison to obtain two fresh snapshots."))),
    };
    let mut view = job.status.lock().expect("comparison status");
    if view.phase != Phase::Running {
        return;
    }
    match outcome {
        Ok(result) => {
            view.phase = Phase::Completed;
            view.result = Some(result);
        }
        Err(e) => {
            view.phase = Phase::Incomplete;
            view.result = None;
            view.error = Some(e);
        }
    }
}

async fn compare(job: &Job, w: &Workbench, p: &Profiles) -> Result<CustomerCompareResult> {
    job.validate(w, p).await?;
    let scope = &job.scope;
    let source_profiles = scope.table.saved_profiles().ok_or_else(super::stale)?;
    let source_owner = (scope.table.connection, scope.table.revision);
    let target_owner = (scope.selection.target, scope.selection.target_revision);
    let source_database = scope.table.table.database_name().to_owned();
    let source = source_profiles
        .run(move |r| r.saved_material_for_database(source_owner, &source_database))
        .await
        .map_err(|_| super::stale())?;
    let target = p
        .run(move |r| r.saved_material(target_owner))
        .await
        .map_err(|_| super::stale())?;
    let pg_login = source.fields.username.clone();
    let my_login = target.fields.username.clone();
    let my_db = target.fields.database.clone();
    #[cfg(test)]
    let ca = p.fixture_ca();
    #[cfg(not(test))]
    let ca = None;
    let pg_live = source
        .connect(ca)
        .await
        .map_err(|e| connect_error(e, Engine::Postgresql))?;
    // An SSH tunnel, if present, outlives the snapshot until the last read is closed.
    let table = &scope.table.table;
    let mut a = pg::Snapshot::begin(pg_live.session, &table.schema, &table.name, table.oid)
        .await
        .map_err(pg_error)?;
    if !a.matches_table(table) || a.login != pg_login || a.role != table.role {
        return Err(super::stale());
    }
    {
        let mut view = job.status.lock().expect("comparison status");
        view.source_at = Some(a.observed_at.clone());
        view.source.version = Some(a.version.clone());
        view.row_security_active = Some(a.row_security_active);
    }
    let mysql = target
        .connect_mysql_editor()
        .await
        .map_err(|e| connect_error(e, Engine::Mysql))?;
    let mut b = my::Snapshot::begin(mysql, "customers")
        .await
        .map_err(my_error)?;
    if b.database != my_db || b.login != my_login || b.table != "customers" {
        return Err(super::stale());
    }
    {
        let mut view = job.status.lock().expect("comparison status");
        view.target_at = Some(b.observed_at.clone());
        view.target.role = b.role.clone();
        view.target.version = Some(b.version.clone());
    }
    job.validate(w, p).await?;
    #[cfg(all(test, feature = "fixtures"))]
    {
        let run = job.status.lock().expect("comparison status").run_id.clone();
        super::super::tests::comparison_flow::pinned(&run).await;
    }
    let mut left = Page::default();
    let mut right = Page::default();
    let mut counts = Counts::default();
    loop {
        if left.needs_page() {
            left.replace(a.next_page().await.map_err(pg_error)?)?
        }
        if right.needs_page() {
            right.replace(b.next_page().await.map_err(my_error)?)?
        }
        // Never classify a one-sided key while the opposite cursor is between pages.
        while !left.needs_page() && !right.needs_page() {
            let (take_a, take_b) = next_sides(left.rows.front(), right.rows.front());
            if !(take_a || take_b) {
                break;
            }
            counts.consume(
                if take_a { left.rows.pop_front() } else { None },
                if take_b { right.rows.pop_front() } else { None },
            );
        }
        let (n, m) = counts.observed();
        {
            let mut view = job.status.lock().expect("comparison status");
            view.source_rows = n.to_string();
            view.target_rows = m.to_string();
        }
        if left.ended && right.ended {
            break;
        }
        tokio::task::yield_now().await;
    }
    a.finish().await.map_err(pg_error)?;
    b.finish().await.map_err(my_error)?;
    job.validate(w, p).await?;
    Ok(counts.finish())
}

#[derive(Default)]
struct Page {
    rows: VecDeque<TransferCustomer>,
    ended: bool,
    last: Option<i64>,
}
impl Page {
    fn needs_page(&self) -> bool {
        self.rows.is_empty() && !self.ended
    }
    fn replace(&mut self, rows: Vec<TransferCustomer>) -> Result<()> {
        for row in &rows {
            if self.last.is_some_and(|key| key >= row.id) {
                return Err(desktop(
                    "The snapshot returned keys outside strict ascending order.",
                ));
            }
            self.last = Some(row.id);
        }
        self.ended = rows.is_empty();
        self.rows = rows.into();
        Ok(())
    }
}
