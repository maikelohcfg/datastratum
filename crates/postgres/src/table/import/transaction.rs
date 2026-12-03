use super::{Prepared, Target, rows::key_label, table_problem};
use crate::table::{
    ReadTransaction, TableError, catalog_rows,
    changes::{ActiveBatch, ApplyOutcome, MutationError, MutationErrorKind},
    command,
};
use crate::{EditorParameter, Event, PageLimits, Session, TransactionStatus};
use datastratum_core::Value;
use datastratum_import::{Problem, Result};
use serde::{Deserialize, Serialize};
use std::{
    future::{Future, ready},
    time::Duration,
};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_postgres::types::ToSql;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Original {
    pub pid: i32,
    pub backend_start: String,
}
impl Original {
    pub async fn capture(s: &mut Session) -> Result<Self> {
        let q = "SELECT pg_catalog.pg_backend_pid(), EXTRACT(epoch FROM backend_start)::pg_catalog.numeric(30,6)::pg_catalog.text FROM pg_catalog.pg_stat_activity WHERE pid OPERATOR(pg_catalog.=) pg_catalog.pg_backend_pid()";
        let rows = catalog_rows(s, q, &[], 1).await.map_err(table_problem)?;
        let Some([Value::Int64(pid), Value::Text(start)]) = rows.first().map(Vec::as_slice) else {
            return Err(Problem::new(
                "The PostgreSQL session identity could not be established.",
            ));
        };
        Ok(Self {
            pid: pid
                .parse()
                .map_err(|_| Problem::new("The PostgreSQL session identifier was invalid."))?,
            backend_start: start.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Inserting { done: usize },
    Committing,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Rejected(Problem),
    RolledBack(Problem),
    Aborted(Problem),
    Committed,
    CommitUnknown(Problem),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowState {
    Matched,
    Absent,
    Different,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub key: String,
    pub state: RowState,
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verification {
    pub matched: usize,
    pub absent: usize,
    pub different: usize,
    pub original_active: bool,
    pub observations: Vec<Observation>,
}

fn rejected() -> Problem {
    Problem::new("The append was cancelled or its authorization changed.")
}
fn backend(error: crate::Error) -> Problem {
    let mut p = Problem::new("PostgreSQL did not complete the append.");
    if let crate::Error::Database { sqlstate, .. } = error {
        if sqlstate == "23505" {
            p.message = "A target key already exists.".into();
        }
        p.sqlstate = Some(sqlstate);
    }
    p
}
fn receipt(e: MutationError) -> Problem {
    let mut p = Problem::new("PostgreSQL did not acknowledge the reviewed commit.");
    p.sqlstate = e.sqlstate;
    p
}

pub async fn append<F, Fut>(
    session: &mut Session,
    target: &Target,
    prepared: &Prepared,
    mut guard: F,
) -> Outcome
where
    F: FnMut(Phase) -> Fut,
    Fut: Future<Output = bool>,
{
    if prepared.fingerprint != target.fingerprint
        || session.transaction_status() != TransactionStatus::Idle
    {
        return Outcome::Rejected(Problem::new(
            "The reviewed import no longer matches this idle target.",
        ));
    }
    if !guard(Phase::Inserting { done: 0 }).await {
        return Outcome::Rejected(rejected());
    }
    let deadline = Instant::now() + Duration::from_secs(300);
    let batch = ActiveBatch {
        session,
        settled: false,
    };
    if !matches!(timeout_at(deadline, command(batch.session, "BEGIN ISOLATION LEVEL READ COMMITTED")).await,
        Ok(Ok(())) if batch.session.transaction_status() == TransactionStatus::Active)
    {
        return Outcome::Aborted(Problem::new(
            "PostgreSQL did not acknowledge the start of the append.",
        ));
    }
    let result = timeout_at(
        deadline,
        insert_all(batch.session, target, prepared, &mut guard),
    )
    .await;
    let problem = match result {
        Ok(Ok(())) => {
            // Nothing can send COMMIT before this caller-owned durable phase transition.
            if matches!(
                timeout_at(deadline, guard(Phase::Committing)).await,
                Ok(true)
            ) {
                return match batch.commit(vec![], deadline).await {
                    ApplyOutcome::Committed { .. } => Outcome::Committed,
                    ApplyOutcome::RolledBack(e) => Outcome::RolledBack(receipt(e)),
                    ApplyOutcome::CommitUnknown(e) => Outcome::CommitUnknown(receipt(e)),
                    ApplyOutcome::Aborted(e) | ApplyOutcome::Rejected(e) => {
                        Outcome::Aborted(receipt(e))
                    }
                };
            }
            rejected()
        }
        Ok(Err(e)) => e,
        Err(_) => Problem::new("The append reached its execution deadline before commit."),
    };
    match batch
        .rollback(MutationError::new(MutationErrorKind::GuardRejected))
        .await
    {
        ApplyOutcome::RolledBack(_) => Outcome::RolledBack(problem),
        _ => Outcome::Aborted(problem),
    }
}

async fn insert_all<F, Fut>(
    s: &mut Session,
    target: &Target,
    data: &Prepared,
    guard: &mut F,
) -> Result<()>
where
    F: FnMut(Phase) -> Fut,
    Fut: Future<Output = bool>,
{
    let paths = catalog_rows(
        s,
        "SELECT pg_catalog.current_setting('search_path')",
        &[],
        1,
    )
    .await
    .map_err(table_problem)?;
    let Some([Value::Text(path)]) = paths.first().map(Vec::as_slice) else {
        return Err(Problem::new(
            "The job session settings could not be confirmed.",
        ));
    };
    command(s, "SET LOCAL search_path TO pg_catalog,pg_temp")
        .await
        .map_err(table_problem)?;
    command(s, "SET LOCAL lock_timeout TO '3s'")
        .await
        .map_err(table_problem)?;
    command(s, "SET LOCAL statement_timeout TO '15s'")
        .await
        .map_err(table_problem)?;
    target.recheck(s, true).await.map_err(table_problem)?;
    let cols = data
        .attnums
        .iter()
        .map(|n| target.table.column(*n).expect("reviewed column"))
        .collect::<Vec<_>>();
    let names = cols
        .iter()
        .map(|c| c.quoted_name())
        .collect::<Vec<_>>()
        .join(", ");
    let binds = cols
        .iter()
        .enumerate()
        .map(|(i, c)| c.bind_text(i + 1))
        .collect::<Vec<_>>()
        .join(", ");
    // Defaults and constraint functions run under the connection's ordinary
    // search path. Qualify the binary comparison as well as every cast in DML.
    catalog_rows(
        s,
        "SELECT pg_catalog.set_config('search_path',$1,true)",
        &[&super::BoundText(path)],
        1,
    )
    .await
    .map_err(table_problem)?;
    let checks = cols.iter().enumerate().map(|(i,c)| {
        let name = c.quoted_name();
        let n = i + 1;
        format!(r#"(CASE WHEN r.{name} IS NULL THEN ${n}::pg_catalog.text IS NULL ELSE
            (r.{name}::pg_catalog.text COLLATE pg_catalog."C") OPERATOR(pg_catalog.=) (${n}::pg_catalog.text COLLATE pg_catalog."C") END)"#)
    }).collect::<Vec<_>>().join(" AND ");
    let sql = format!(
        "INSERT INTO {} AS r ({names}) VALUES ({binds}) RETURNING r.tableoid, CASE WHEN false THEN r.* END, ({checks})",
        target.table.qualified_name()
    );
    let oid = target.table.oid.to_string();
    for (index, row) in data.rows.iter().enumerate() {
        if !guard(Phase::Inserting { done: index }).await {
            return Err(rejected());
        }
        let bound: Vec<_> = row
            .iter()
            .map(|v| EditorParameter::new(v.as_deref()))
            .collect();
        let params: Vec<_> = bound.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
        let mut exact = false;
        let result = {
            let op = s.operation().map_err(backend)?.expect_relation(target.table.oid,1,target.table.row_type_oid);
            let work = op.run(&sql, &params, PageLimits::default(), |event| {
                if let Event::Page(page) = event {
                    exact = matches!(page.rows.as_slice(), [row] if
                        matches!(row.as_slice(), [Value::UInt64(tableoid), Value::Null, Value::Bool(true)] if tableoid == &oid));
                }
                ready(Ok(()))
            });
            tokio::pin!(work);
            loop {
                tokio::select! {
                    result = &mut work => break result,
                    _ = tokio::time::sleep(Duration::from_millis(120)) => {
                        if !guard(Phase::Inserting { done: index }).await {
                            // The editor cancel token retires its backend because a delayed
                            // PostgreSQL cancel packet could hit the next statement. Here
                            // the only next statement is ROLLBACK. Drain this bounded row
                            // so the job can collect the server's rollback acknowledgment.
                            let _ = work.await;
                            return Err(rejected());
                        }
                    }
                }
            }
        }.map_err(|e| backend(e).at(index + 1, None))?;
        if result.affected_rows != Some(1) || result.returned_rows != 1 || !exact {
            return Err(
                Problem::new("The target did not return exactly the reviewed row.")
                    .at(index + 1, None),
            );
        }
    }
    command(s, "SET LOCAL search_path TO pg_catalog, pg_temp")
        .await
        .map_err(table_problem)?;
    target.recheck(s, true).await.map_err(table_problem)?;
    Ok(())
}

pub async fn verify(
    fresh: &mut Session,
    target: &Target,
    data: &Prepared,
    original: &Original,
) -> Result<Verification> {
    if target.fingerprint != data.fingerprint {
        return Err(Problem::new(
            "The saved target and reviewed input no longer match.",
        ));
    }
    // PostgreSQL chooses a repeatable-read snapshot on the first query. Prove
    // the writer ended before opening the snapshot that will compare its rows.
    {
        let mut probe = ReadTransaction::begin_for_import(fresh)
            .await
            .map_err(table_problem)?;
        let active = async {
            command(
                probe.session,
                "SET LOCAL search_path TO pg_catalog, pg_temp",
            )
            .await?;
            target.recheck(probe.session, false).await?;
            let sql = "SELECT EXISTS (SELECT FROM pg_catalog.pg_stat_activity WHERE pid=$1 AND
                (backend_start IS NULL OR EXTRACT(epoch FROM backend_start)::pg_catalog.numeric(30,6)::pg_catalog.text=$2))";
            let live = catalog_rows(
                probe.session,
                sql,
                &[&original.pid, &super::BoundText(&original.backend_start)],
                1,
            )
            .await?;
            match live.first().map(Vec::as_slice) {
                Some([Value::Bool(active)]) => Ok(*active),
                _ => Err(TableError::Catalog),
            }
        };
        let status = timeout(Duration::from_secs(30), active)
            .await
            .unwrap_or(Err(TableError::QueryLimit));
        if probe.finish(status).await.map_err(table_problem)? {
            return Ok(Verification {
                original_active: true,
                ..Default::default()
            });
        }
    }
    let mut read = ReadTransaction::snapshot(fresh)
        .await
        .map_err(table_problem)?;
    let verified = timeout(
        Duration::from_secs(120),
        verify_rows(read.session, target, data),
    )
    .await
    .unwrap_or(Err(TableError::QueryLimit));
    let observations = read.finish(verified).await.map_err(table_problem)?;
    drop(read);
    // Recheck current catalog identity outside the earlier MVCC snapshot. This
    // detects replacement while a read was waiting for its relation lock.
    let checked = Target::inspect(fresh, &target.table)
        .await
        .map_err(table_problem)?;
    if checked.fingerprint != target.fingerprint {
        return Err(table_problem(TableError::Changed));
    }
    Ok(observations)
}
async fn verify_rows(
    s: &mut Session,
    target: &Target,
    data: &Prepared,
) -> std::result::Result<Verification, TableError> {
    command(s, "SET LOCAL search_path TO pg_catalog,pg_temp").await?;
    target.recheck(s, false).await?;
    let mut outcome = Verification::default();
    let cols = data
        .attnums
        .iter()
        .map(|a| target.table.column(*a).expect("reviewed column"))
        .collect::<Vec<_>>();
    let on = data
        .keys
        .iter()
        .map(|&i| {
            format!(
                "r.{} = (v.cells->>{i})::pg_catalog.{}",
                cols[i].quoted_name(),
                cols[i].type_name
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    let same = cols.iter().enumerate().map(|(i, col)| {
        let name = col.quoted_name();
        format!(r#"r.{name}::pg_catalog.text COLLATE pg_catalog."C" IS NOT DISTINCT FROM (v.cells->>{i}) COLLATE pg_catalog."C""#)
    }).collect::<Vec<_>>().join(" AND ");
    let q = format!(
        "SELECT r.tableoid, CASE WHEN false THEN r.* END, CASE WHEN r.tableoid IS NULL THEN 'absent' WHEN {same} THEN 'matched' ELSE 'different' END::pg_catalog.text FROM pg_catalog.jsonb_array_elements($1::pg_catalog.text::pg_catalog.jsonb) WITH ORDINALITY v(cells,n) LEFT JOIN ONLY {} r ON {on} ORDER BY v.n",
        target.table.qualified_name()
    );
    let target_oid = target.table.oid.to_string();
    let mut at = 0;
    while at < data.rows.len() {
        // A chunk is bounded in rows and input bytes, even when most fields contain escapes.
        let start = at;
        let mut bytes = 0;
        while at < data.rows.len() && at - start < 128 && bytes < 512 * 1024 {
            bytes += data.rows[at]
                .iter()
                .map(|s| s.as_ref().map_or(4, |v| v.len() * 6 + 3))
                .sum::<usize>();
            at += 1;
        }
        let input =
            serde_json::to_string(&data.rows[start..at]).map_err(|_| TableError::InvalidInput)?;
        let op = s
            .operation()?
            .expect_relation(target.table.oid, 1, target.table.row_type_oid);
        let rows =
            crate::table::bounded_rows(op, &q, &[&super::BoundText(&input)], at - start).await?;
        if rows.len() != at - start {
            return Err(TableError::Catalog);
        }
        for (i, row) in rows.into_iter().enumerate() {
            let state = match row.as_slice() {
                [Value::Null, Value::Null, Value::Text(v)] if v == "absent" => {
                    outcome.absent += 1;
                    RowState::Absent
                }
                [Value::UInt64(oid), Value::Null, Value::Text(v)]
                    if oid == &target_oid && v == "matched" =>
                {
                    outcome.matched += 1;
                    RowState::Matched
                }
                [Value::UInt64(oid), Value::Null, Value::Text(v)]
                    if oid == &target_oid && v == "different" =>
                {
                    outcome.different += 1;
                    RowState::Different
                }
                _ => return Err(TableError::Catalog),
            };
            if outcome.observations.len() < 20 {
                outcome.observations.push(Observation {
                    key: key_label(&data.rows[start + i], &data.keys),
                    state,
                });
            }
        }
    }
    Ok(outcome)
}
