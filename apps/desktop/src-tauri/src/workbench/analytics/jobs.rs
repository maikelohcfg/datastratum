use super::definitions::valid_alias;
use super::{Error, ErrorKind, Local, Result, busy, error, stale, unavailable};
use crate::workbench::duckdb_sources::native;
use datastratum_activity::Action;
use datastratum_core::{
    AnalyticsConfig, AnalyticsDataset, AnalyticsJob, AnalyticsJobState as JobState,
    AnalyticsOperation as Op, AnalyticsOutput, AnalyticsReview, AnalyticsSnapshot,
    DuckdbSourceKind, OperationState,
};
use datastratum_duckdb::{
    Session, Table,
    analytics::{JoinSpec, Refusal, Workspace},
};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::task::JoinHandle;
use uuid::Uuid;

pub(super) enum Intent {
    Copy { review_id: String, alias: String },
    Join(AnalyticsConfig),
}
impl Intent {
    fn digest(&self) -> [u8; 32] {
        let bytes = match self {
            Self::Copy { review_id, alias } => serde_json::to_vec(&("copy", review_id, alias)),
            Self::Join(config) => serde_json::to_vec(&("join", config)),
        }
        .expect("analytics request fields are JSON strings");
        Sha256::digest(bytes).into()
    }
}

enum Work {
    Copy {
        source: Box<Session>,
        table: Option<Table>,
        review: Box<AnalyticsReview>,
        alias: String,
    },
    Join(AnalyticsConfig),
}
enum Product {
    /// A new copy, and the stored size of every copy as of now: a checkpoint can
    /// correct the size of an earlier copy that had stayed in the log.
    Dataset(AnalyticsDataset, Vec<(String, Option<u64>)>),
    Output(AnalyticsOutput),
}
struct Finished {
    native: Option<Workspace>,
    outcome: Result<Product>,
    logged: bool,
}

pub(super) struct Worker {
    signal: Arc<AtomicBool>,
    task: JoinHandle<Finished>,
}
#[cfg(test)]
pub(crate) struct Gate {
    pub(crate) before: bool,
    pub(crate) entered: tokio::sync::oneshot::Sender<()>,
    pub(crate) release: tokio::sync::oneshot::Receiver<()>,
}

impl Work {
    fn kind(&self) -> Option<DuckdbSourceKind> {
        match self {
            Self::Copy { review, .. } => Some(review.kind),
            Self::Join(_) => None,
        }
    }
    fn execute(self, workspace: &mut Workspace, cancel: &AtomicBool) -> Result<Product> {
        match self {
            Self::Copy {
                source,
                table,
                review,
                alias,
            } => {
                let copy = workspace
                    .copy(&source, table.as_ref(), &alias, &review.columns, cancel)
                    .map_err(native)?;
                Ok(Product::Dataset(
                    AnalyticsDataset {
                        kind: copy.kind,
                        alias: copy.alias,
                        columns: copy.columns,
                        rows: copy.rows.to_string(),
                        stored_bytes: copy.stored_bytes.map(|bytes| bytes.to_string()),
                        name: review.name,
                        path: review.path,
                        table: review.table,
                    },
                    workspace
                        .datasets()
                        .iter()
                        .map(|d| (d.alias.clone(), d.stored_bytes))
                        .collect(),
                ))
            }
            Self::Join(config) => {
                let spec = JoinSpec {
                    left_key: config.left_key.clone(),
                    right_key: config.right_key.clone(),
                    group: config.group.clone(),
                    measure: config.measure.clone(),
                };
                let output = workspace.join(&spec, cancel).map_err(native)?;
                Ok(Product::Output(AnalyticsOutput {
                    config,
                    joined_columns: output.joined.columns,
                    joined_rows: output.joined.rows,
                    chart_columns: output.chart.columns,
                    chart_rows: output.chart.rows,
                    matched_rows: output.matched.to_string(),
                    joined_value_too_large: output.value_too_large,
                    joined_sql: output.joined_sql,
                    chart_sql: output.chart_sql,
                }))
            }
        }
    }
}

fn interrupted(error: &Error, requested: bool) -> bool {
    requested && error.native_type.as_deref() == Some("DUCKDB_ERROR_INTERRUPT")
}

impl Local {
    pub(super) async fn start(
        &mut self,
        jobs: &crate::background_jobs::Jobs,
        request: Uuid,
        intent: Intent,
    ) -> Result<AnalyticsSnapshot> {
        self.settle(false).await;
        let digest = intent.digest();
        if let Some(prior) = self.requests.get(&request) {
            return if prior == &digest
                && self
                    .snapshot
                    .job
                    .as_ref()
                    .is_some_and(|j| j.id == request.to_string())
            {
                Ok(self.snapshot.clone())
            } else {
                Err(stale())
            };
        }
        self.ready()?;
        if self.requests.len() >= 4096 {
            return Err(error(
                ErrorKind::Limit,
                "Open a new workspace to start more analytics jobs.",
            ));
        }
        let permit = jobs.admit().map_err(|s| error(ErrorKind::Limit, s))?;
        // For a copy: the rows the source was expected to hold, when its metadata said.
        let mut expected: Option<Option<String>> = None;
        let work = match intent {
            Intent::Copy { review_id, alias } => {
                let (review, _) = self
                    .picked
                    .as_ref()
                    .and_then(|p| p.review.as_ref())
                    .filter(|(r, _)| r.review_id == review_id)
                    .ok_or_else(stale)?;
                if !review.schema_matches {
                    return Err(error(
                        ErrorKind::Invalid,
                        "Choose a source that matches the saved schema.",
                    ));
                }
                if !valid_alias(&alias)
                    || self
                        .snapshot
                        .datasets
                        .iter()
                        .any(|d| d.alias.eq_ignore_ascii_case(&alias) || d.kind == review.kind)
                {
                    return Err(error(
                        ErrorKind::Invalid,
                        "Use a unique SQL name of 1–32 letters, digits or underscores, starting with a letter or underscore.",
                    ));
                }
                if self
                    .snapshot
                    .definition
                    .as_ref()
                    .and_then(|d| d.inputs.iter().find(|i| i.kind == review.kind))
                    .is_some_and(|i| i.alias != alias)
                {
                    return Err(error(
                        ErrorKind::Invalid,
                        "Use the saved dataset alias when reopening this definition.",
                    ));
                }
                let picked = self.picked.take().expect("checked choice");
                let (review, table) = picked.review.expect("checked review");
                expected = Some(review.estimated_rows.clone());
                Work::Copy {
                    source: Box::new(picked.source),
                    table,
                    review: Box::new(review),
                    alias,
                }
            }
            Intent::Join(config) => {
                if self.snapshot.datasets.len() != 2 {
                    return Err(error(
                        ErrorKind::Invalid,
                        "Copy both inputs before joining them.",
                    ));
                }
                if [
                    &config.left_key,
                    &config.right_key,
                    &config.group,
                    &config.measure,
                ]
                .iter()
                .any(|v| v.is_empty() || v.len() > 4096)
                {
                    return Err(error(
                        ErrorKind::Invalid,
                        "Choose join and chart columns from the copied datasets.",
                    ));
                }
                Work::Join(config)
            }
        };
        self.bump_picker();
        let kind = work.kind();
        let (op, action) = if kind.is_some() {
            (Op::Copy, Action::AnalyticsCopy)
        } else {
            (Op::Join, Action::AnalyticsJoin)
        };
        let mut workspace = self.native.take().ok_or_else(busy)?;
        let signal = Arc::new(AtomicBool::new(false));
        let cancel = signal.clone();
        let journal = self.audit.clone();
        #[cfg(test)]
        let mut gate = self.receipt_gate.take();
        let task = tokio::spawn(async move {
            let _permit = permit;
            let mut journal = journal.lock().await;
            if journal.begin_read(action, request).await.is_err() {
                return Finished {
                    native: Some(workspace),
                    outcome: Err(error(
                        ErrorKind::Unavailable,
                        "The activity journal could not start the job.",
                    )),
                    logged: false,
                };
            }
            #[cfg(test)]
            if gate.as_ref().is_some_and(|g| g.before)
                && let Some(gate) = gate.take()
            {
                let _ = gate.entered.send(());
                let _ = gate.release.await;
            }
            let flag = cancel.clone();
            let observed = tokio::task::spawn_blocking(move || {
                let result = work.execute(&mut workspace, &flag);
                (workspace, result)
            })
            .await;
            let (engine, outcome, state) = match observed {
                Ok((workspace, result)) => {
                    let state = match &result {
                        Ok(_) => OperationState::Completed,
                        Err(e) if interrupted(e, cancel.load(Ordering::Acquire)) => {
                            OperationState::Cancelled
                        }
                        Err(_) => OperationState::Failed,
                    };
                    (Some(workspace), result, state)
                }
                Err(_) => (None, Err(unavailable()), OperationState::OutcomeUnknown),
            };
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.entered.send(());
                let _ = gate.release.await;
            }
            let logged = journal.finish(state).await.is_ok();
            Finished {
                native: engine,
                outcome,
                logged,
            }
        });
        self.snapshot.job = Some(AnalyticsJob {
            id: request.to_string(),
            operation: op,
            state: JobState::Running,
            kind,
            message: None,
            copied_rows: expected.as_ref().map(|_| "0".to_owned()),
            expected_rows: expected.flatten(),
        });
        self.snapshot.output = None;
        self.requests.insert(request, digest);
        self.worker = Some(Worker { signal, task });
        self.changed();
        Ok(self.snapshot.clone())
    }

    pub(super) fn request_cancel(&mut self) {
        let Some(worker) = &self.worker else { return };
        let job = self.snapshot.job.as_mut().expect("running analytics job");
        if !worker.signal.swap(true, Ordering::AcqRel) {
            job.state = JobState::Cancelling;
            self.changed();
        }
    }

    pub(super) async fn settle(&mut self, wait: bool) {
        let Some(worker) = self.worker.as_mut() else {
            return;
        };
        if !wait && !worker.task.is_finished() {
            return;
        }
        let result = (&mut worker.task).await;
        let requested = worker.signal.load(Ordering::Acquire);
        self.worker = None;
        let job = self.snapshot.job.as_mut().expect("active analytics job");
        let Finished {
            native,
            outcome,
            logged,
        } = result.unwrap_or_else(|_| Finished {
            native: None,
            outcome: Err(unavailable()),
            logged: false,
        });
        self.native = native;
        match outcome {
            Ok(product) => {
                match product {
                    Product::Output(a) => self.snapshot.output = Some(a),
                    Product::Dataset(d, stored) => {
                        job.copied_rows = Some(d.rows.clone());
                        self.snapshot.datasets.push(d);
                        for dataset in &mut self.snapshot.datasets {
                            if let Some((_, bytes)) =
                                stored.iter().find(|(alias, _)| *alias == dataset.alias)
                            {
                                dataset.stored_bytes = bytes.map(|b| b.to_string());
                            }
                        }
                    }
                }
                job.state = JobState::Completed;
                if requested {
                    job.message =
                        Some("The operation completed before cancellation took effect.".into());
                }
            }
            Err(e) if interrupted(&e, requested) => {
                job.state = JobState::Cancelled;
                job.message = Some(
                    "Operation cancelled. Previously completed dataset copies are available."
                        .into(),
                );
            }
            Err(e) => {
                job.state = JobState::Failed;
                let free_disk;
                let message = if self.native.is_none() {
                    self.snapshot.datasets.clear();
                    self.snapshot.output = None;
                    "The temporary workspace was lost. Close it, then open a new workspace and choose the source files again."
                } else {
                    let refusal = self.native.as_ref().and_then(Workspace::refusal);
                    let native = e.native_type.as_deref();
                    match (e.kind, job.operation) {
                        _ if refusal == Some(Refusal::Budget) => match job.operation {
                            Op::Copy => {
                                "The copy reached the workspace's disk budget. The pending copy was discarded; its disk stays in use until you close the workspace."
                            }
                            Op::Join => {
                                "The join needs more temporary disk than the workspace's budget leaves. Close the workspace and open a new one. Both copies remain available."
                            }
                        },
                        _ if let Some(Refusal::FreeDisk { needed }) = refusal => {
                            free_disk = match job.operation {
                                Op::Copy => format!(
                                    "Free disk is too low: this copy needs {} free while it runs, the 2 GiB that DataStratum leaves for the computer and what DuckDB could still write. Free disk space and copy again. The pending copy was discarded; its disk stays in use until you close the workspace.",
                                    gib(needed)
                                ),
                                Op::Join => format!(
                                    "Free disk is too low: the join needs more than the {} that DataStratum leaves for the computer. Free disk space and run the join again. Both copies remain available.",
                                    gib(needed)
                                ),
                            };
                            &free_disk
                        }
                        (ErrorKind::Limit, Op::Copy)
                            if native == Some("DUCKDB_ERROR_OUT_OF_MEMORY") =>
                        {
                            "DuckDB ran out of memory, or out of the temporary disk the workspace allows, during the copy. The pending copy was discarded."
                        }
                        (ErrorKind::Limit, Op::Join)
                            if native == Some("DUCKDB_ERROR_OUT_OF_MEMORY") =>
                        {
                            "The join needed more memory, or more temporary disk than the workspace has left. Both copies remain available."
                        }
                        _ if native == Some("DUCKDB_ERROR_IO") => {
                            "DuckDB could not read or write a file; the disk may be full. Nothing partial was kept."
                        }
                        (ErrorKind::Limit, Op::Join) if refusal == Some(Refusal::ChartValue) => {
                            "A chart value is too large to show. Choose another group column. Both copies remain available."
                        }
                        (ErrorKind::Limit, Op::Join) => {
                            "The chart has more than 1,000 groups or 512 KiB of data. Choose a group column with fewer values. Both copies remain available."
                        }
                        (ErrorKind::Invalid, Op::Join) => {
                            "Choose matching join key types and an exact numeric measure from the two dataset copies."
                        }
                        (ErrorKind::Replaced | ErrorKind::Missing | ErrorKind::Stale, Op::Copy) => {
                            "The selected source changed before the copy finished. The pending copy was discarded. Choose the file again."
                        }
                        _ => &e.message,
                    }
                };
                job.message = Some(match e.native_type {
                    Some(native_type) => format!("{message} ({native_type})"),
                    None => message.to_owned(),
                });
            }
        }
        if !logged {
            job.message
                .get_or_insert_with(String::new)
                .push_str(" The local activity journal could not confirm this receipt.");
        }
        self.changed();
    }
}

/// A disk size in GiB with one decimal, as the analytics messages show it.
fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / f64::from(1u32 << 30))
}
