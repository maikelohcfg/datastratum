//! A job uses one prepared SELECT, one read-only PostgreSQL snapshot and one
//! physical connection. Each writer acknowledgement gates the next native page.

use std::{
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use datastratum_core::{Row, TableQuery, Value};

use super::{BoundText, ReadTransaction, Table, TableError, browse::ReadPlan, catalog};
use crate::{Error, Event, PageLimits, Session, ToSql, TransactionStatus};

impl Table {
    /// Validate structured filters, order and their typed input budget without
    /// touching a database or a destination. A grid page limit has no effect.
    pub fn validate_export_query(&self, query: &TableQuery) -> Result<(), TableError> {
        ReadPlan::export(self, query).map(|_| ())
    }

    /// Stream the complete, committed scope through the fresh job connection.
    /// Rows are in visible_columns() order; NULL and native typed values never
    /// cross an intermediate text representation.
    pub async fn stream_export<F, Fut>(
        &self,
        fresh: &mut Session,
        query: &TableQuery,
        sink: F,
    ) -> Result<u64, TableError>
    where
        F: FnMut(Vec<Row>) -> Fut,
        Fut: Future<Output = Result<(), ()>>,
    {
        self.stream_export_until(fresh, query, sink, std::future::pending())
            .await
    }

    /// Stop only this dedicated backend. A CancelRequest has no server reply.
    /// Keep polling its original connection until PostgreSQL acknowledges the
    /// snapshot rollback, and retire it before any late cancel can hit new work.
    pub async fn stream_export_until<F, Fut>(
        &self,
        fresh: &mut Session,
        query: &TableQuery,
        mut sink: F,
        stop: impl Future<Output = ()>,
    ) -> Result<u64, TableError>
    where
        F: FnMut(Vec<Row>) -> Fut,
        Fut: Future<Output = Result<(), ()>>,
    {
        if self.belongs_to(fresh) {
            return Err(TableError::WrongSession);
        }
        if fresh.transaction_status() != TransactionStatus::Idle {
            return Err(TableError::Busy);
        }
        let plan = ReadPlan::export(self, query)?;
        let token = fresh
            .client
            .as_ref()
            .ok_or(Error::SessionClosed)?
            .cancel_token();
        let transport = fresh.transport.clone();
        let stopping = AtomicBool::new(false);
        let settling = AtomicBool::new(false);
        let check_stop = || {
            if stopping.load(Ordering::Acquire) {
                Err(TableError::ExportStopped)
            } else {
                Ok(())
            }
        };

        let finished = {
            let mut read = std::pin::pin!(async {
                check_stop()?;
                let mut snapshot = ReadTransaction::snapshot(fresh).await?;
                let result = async {
                    check_stop()?;
                    let source =
                        catalog::describe(snapshot.session, &self.schema, &self.name).await?;
                    self.check_fresh_descriptor(&source, snapshot.session)?;
                    check_stop()?;
                    source.verify_locked(snapshot.session).await?;
                    check_stop()?;
                    stream(&source, &plan, snapshot.session, &mut sink).await
                }
                .await;
                settling.store(true, Ordering::Release);
                snapshot.finish(result).await
            });
            tokio::select! {
                biased;
                () = stop => stopping.store(true, Ordering::Release),
                result = &mut read => return result,
            }
            let cancel = async {
                loop {
                    // A packet can arrive between catalog statements or before
                    // a query enters its lock wait. Identity is fixed for this job.
                    if !settling.load(Ordering::Acquire) {
                        let _ = crate::cancel_backend(&token, &transport).await;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            };
            tokio::select! {
                biased;
                result = &mut read => Some(result),
                () = tokio::time::sleep(Duration::from_secs(7)) => None,
                () = cancel => unreachable!(),
            }
        };
        let confirmed = finished.is_some() && fresh.transaction_status() == TransactionStatus::Idle;
        fresh.retire();
        Err(if confirmed {
            TableError::ExportStopped
        } else {
            let cause = finished
                .and_then(Result::err)
                .filter(|error| !matches!(error, TableError::ExportStopped));
            TableError::ExportStopUnconfirmed(cause.map(Box::new))
        })
    }
}

async fn stream<F, Fut>(
    table: &Table,
    plan: &ReadPlan,
    session: &mut Session,
    sink: &mut F,
) -> Result<u64, TableError>
where
    F: FnMut(Vec<Row>) -> Fut,
    Fut: Future<Output = Result<(), ()>>,
{
    let redacted: Vec<_> = plan.parameters.iter().map(|s| BoundText(s)).collect();
    let params: Vec<&(dyn ToSql + Sync)> = redacted.iter().map(|s| s as _).collect();
    let width = table.visible_columns().count();
    let mut wrong_shape = false;
    // A job is not subject to the editor's whole-operation deadline. Native
    // statement_timeout still applies. The guarded transaction is also dropped
    // whenever the job owner cancels it or the runtime stops this worker.
    let result = session
        .operation()?
        .expect_relation(table.oid, plan.marker, table.row_type_oid)
        .execute(&plan.sql, &params, PageLimits::default(), |event| {
            let pending = match event {
                Event::Columns(columns) => {
                    wrong_shape = columns.len() != width + 1
                        || !table
                            .visible_columns()
                            .zip(&columns)
                            .all(|(source, actual)| source.name == actual.name);
                    None
                }
                Event::Page(mut page) => {
                    wrong_shape = page
                        .rows
                        .iter_mut()
                        .any(|r| r.pop() != Some(Value::Null) || r.len() != width);
                    (!wrong_shape).then(|| sink(page.rows))
                }
            };
            let invalid = wrong_shape;
            async move {
                if invalid {
                    return Err(Error::ConsumerClosed);
                }
                if let Some(output) = pending {
                    output.await.map_err(|()| Error::ConsumerClosed)?;
                }
                Ok(())
            }
        })
        .await;
    if wrong_shape {
        return Err(TableError::Changed);
    }
    let completion = match result {
        Ok(completion) => completion,
        Err(Error::ResultShapeChanged) => return Err(TableError::Changed),
        Err(
            Error::ConsumerClosed | Error::ConsumerClosedBeforeDispatch | Error::Delivery { .. },
        ) => return Err(TableError::ExportSink),
        Err(other) => return Err(other.into()),
    };
    if completion.transaction != TransactionStatus::Active
        || completion
            .command_tag
            .as_deref()
            .and_then(|tag| tag.strip_prefix("SELECT "))
            .and_then(|n| n.parse::<u64>().ok())
            != Some(completion.returned_rows)
    {
        return Err(TableError::Catalog);
    }
    Ok(completion.returned_rows)
}
