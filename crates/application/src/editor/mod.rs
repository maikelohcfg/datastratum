//! One physical PostgreSQL session and one serial executor per SQL editor.
//! Results and cancellation remain accessible without acquiring the driver.

mod worker;

use crate::Activity;
use datastratum_activity::SessionLease;
use datastratum_core::{
    Column, EditorBatch, EditorBinding, EditorPage, EditorPlanSnapshot, EditorPlanState,
    EditorRange, EditorScope, EditorSnapshot, EditorState, EditorStatement, EditorTransaction,
    MAX_EDITOR_BINDING_BYTES, MAX_EDITOR_BINDINGS, MAX_EDITOR_BINDINGS_BYTES, OperationContext,
    QueryExportSink, QueryRunSource, ResultPage,
};
use datastratum_postgres::{Cancellation, Session, TransactionStatus};
use datastratum_results::{EDITOR_PAGE_SIZES, Limits, ResultStore};
use datastratum_sql_text::{Scope, Statement};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Error)]
pub enum EditorError {
    #[error("The editor session is closed. Open a new editor to reconnect.")]
    Closed,
    #[error("An execution is already active in this editor.")]
    Busy,
    #[error("Roll back the failed transaction before estimating a statement.")]
    FailedTransaction,
    #[error("The execution reference is stale or has already been used.")]
    Stale,
    #[error(
        "This execution request already belongs to a different SQL document, selection or parameter set."
    )]
    RequestChanged,
    #[error("Supply a value or an explicit NULL for each parameter in this SQL scope.")]
    MissingBinding,
    #[error("A supplied parameter does not belong to this SQL scope.")]
    ExtraBinding,
    #[error("Supply each SQL parameter only once.")]
    DuplicateBinding,
    #[error("The SQL parameters exceed the supported count or UTF-8 byte limits.")]
    BindingLimit,
    #[error("A PostgreSQL text parameter cannot contain a zero byte.")]
    BindingText,
    #[error(
        "The editor's PostgreSQL transaction or session settings could not be verified. Open a fresh editor."
    )]
    Dialect,
    #[error("{0}")]
    Source(#[from] datastratum_sql_text::Error),
    #[error("The saved target revision could not be verified. Reopen the profile to reconnect.")]
    Target,
    #[error("Execution stopped before this statement was dispatched.")]
    Stopped,
    #[error("The operation journal is unavailable. SQL was not submitted again.")]
    Audit,
    #[error("This stored result page is unavailable for this execution.")]
    Page,
    #[error("Run and export accepts one complete current or selected statement.")]
    ExportStatement,
    #[error("The result store could not retain this output within its limits.")]
    Storage,
    #[error("The result storage quota was reached.")]
    RetentionQuota,
    #[error(
        "PostgreSQL did not confirm that this session ended or that it rolled back its transaction."
    )]
    Disconnect,
    #[error("The PostgreSQL disconnect and local audit retirement could not both be confirmed.")]
    DisconnectAndAudit,
    #[error("The native editor worker is unavailable.")]
    Worker,
}

#[derive(Clone)]
pub struct EditorResults(Arc<AsyncMutex<ResultStore>>);

impl EditorResults {
    /// Share this instance across editors so disk and memory quotas cover the whole application.
    pub fn new(directory: &Path) -> Self {
        let limits = Limits {
            max_results: 2048,
            ..Limits::default()
        };
        Self(Arc::new(AsyncMutex::new(ResultStore::new(
            directory, limits,
        ))))
    }

    async fn access<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut ResultStore) -> Result<T, datastratum_results::Error>
        + Send
        + 'static,
    ) -> Result<T, EditorError> {
        // A waiter does not occupy a blocking-pool thread while the single store is busy.
        let mut store = self.0.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || operation(&mut store))
            .await
            .map_err(|_| EditorError::Worker)?
            .map_err(|error| match error {
                datastratum_results::Error::Quota => EditorError::RetentionQuota,
                _ => EditorError::Storage,
            })
    }
}

#[derive(Clone)]
pub struct Editor(Arc<Handle>);

pub type EditorGuard =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

struct Handle {
    shared: Arc<Shared>,
    commands: mpsc::Sender<Request>,
    shutdown: watch::Sender<bool>,
    finished: watch::Receiver<Option<Result<(), EditorError>>>,
}

/// The saved profile identifies an editor to its caller. Its journal owner
/// separates locally retained SQL for databases opened from the same profile.
#[derive(Clone, Copy)]
pub struct EditorConnection {
    pub profile: Uuid,
    pub journal: Uuid,
}

impl From<Uuid> for EditorConnection {
    fn from(profile: Uuid) -> Self {
        Self {
            profile,
            journal: profile,
        }
    }
}

struct Shared {
    runtime: tokio::runtime::Handle,
    connection: EditorConnection,
    revision: u32,
    replay_salt: Uuid,
    lease: Arc<SessionLease>,
    activity: Activity,
    results: EditorResults,
    guard: Option<EditorGuard>,
    state: Mutex<State>,
}

struct State {
    transaction: EditorTransaction,
    batch: Option<Batch>,
    admitting: bool,
    plan: Option<PlanReceipt>,
    native_cancel: Option<(Uuid, Cancellation)>,
    closed: bool,
    audit_blocked: bool,
}

impl State {
    fn observe_transaction(&mut self, status: EditorTransaction) {
        self.transaction = status;
        if status == EditorTransaction::Unknown
            && let Some(plan) = self.plan.as_mut()
        {
            plan.native_json = None;
        }
    }
}

struct PlanReceipt {
    id: Uuid,
    fingerprint: [u8; 32],
    snapshot: EditorPlanSnapshot,
    cancel: watch::Sender<bool>,
    native_json: Option<String>,
}

impl PlanReceipt {
    fn active(&self) -> bool {
        matches!(
            self.snapshot.state,
            EditorPlanState::Planning | EditorPlanState::Cancelling
        )
    }
}

struct Batch {
    id: Uuid,
    fingerprint: [u8; 32],
    view: EditorBatch,
    outputs: Vec<Output>,
}

struct Output {
    context: OperationContext,
    columns: Vec<Column>,
    described: bool,
    first_rows: Vec<u64>,
    retained_rows: u64,
}

struct Bindings(BTreeMap<String, Option<String>>);

impl Bindings {
    fn new(bindings: Vec<EditorBinding>) -> Result<Self, EditorError> {
        if bindings.len() > MAX_EDITOR_BINDINGS {
            return Err(EditorError::BindingLimit);
        }
        let mut values = BTreeMap::new();
        let mut bytes: usize = 0;
        for EditorBinding { key, value } in bindings {
            let text = value.as_deref().unwrap_or("");
            bytes = bytes.saturating_add(key.len()).saturating_add(text.len());
            if text.len() > MAX_EDITOR_BINDING_BYTES || bytes > MAX_EDITOR_BINDINGS_BYTES {
                return Err(EditorError::BindingLimit);
            }
            if text.as_bytes().contains(&0) || key.as_bytes().contains(&0) {
                return Err(EditorError::BindingText);
            }
            if values.insert(key, value).is_some() {
                return Err(EditorError::DuplicateBinding);
            }
        }
        Ok(Self(values))
    }

    fn check_scope(&self, statements: &[Statement]) -> Result<(), EditorError> {
        let mut required = BTreeSet::new();
        for key in statements.iter().flat_map(Statement::parameters) {
            if !self.0.contains_key(key) {
                return Err(EditorError::MissingBinding);
            }
            required.insert(key);
        }
        if required.len() != self.0.len() {
            return Err(EditorError::ExtraBinding);
        }
        Ok(())
    }
}

struct Submission {
    previous: Option<Uuid>,
    id: Uuid,
    source: String,
    start: u32,
    end: u32,
    scope: EditorScope,
    bindings: Bindings,
    /// The statement time limit for this run. `None` waits as long as the
    /// statement runs; Cancel always remains available.
    time_limit: Option<std::time::Duration>,
}

impl Submission {
    // Only this digest survives execution. Length framing distinguishes arbitrary text,
    // field boundaries, and NULL from an empty string. Key order has no execution meaning.
    fn fingerprint(&self, salt: Uuid) -> [u8; 32] {
        fn text(hash: &mut Sha256, input: &str) {
            hash.update((input.len() as u64).to_be_bytes());
            hash.update(input.as_bytes());
        }
        let mut hash = Sha256::new();
        hash.update(b"DataStratum editor request v1");
        hash.update(salt.as_bytes());
        hash.update([u8::from(self.previous.is_some())]);
        if let Some(previous) = self.previous {
            hash.update(previous.as_bytes());
        }
        hash.update(self.start.to_be_bytes());
        hash.update(self.end.to_be_bytes());
        hash.update([match self.scope {
            EditorScope::Statement => 0,
            EditorScope::Selection => 1,
            EditorScope::All => 2,
        }]);
        text(&mut hash, &self.source);
        hash.update(
            self.time_limit
                .map_or(u64::MAX, |limit| limit.as_secs())
                .to_be_bytes(),
        );
        for (key, value) in &self.bindings.0 {
            text(&mut hash, key);
            hash.update([u8::from(value.is_some())]);
            if let Some(value) = value {
                text(&mut hash, value);
            }
        }
        hash.finalize().into()
    }
}

enum Request {
    Run {
        submission: Submission,
        fingerprint: [u8; 32],
        response: oneshot::Sender<Result<EditorSnapshot, EditorError>>,
        export: Option<QueryExportSink>,
    },
    Estimate {
        submission: Submission,
        fingerprint: [u8; 32],
        response: oneshot::Sender<Result<EditorPlanSnapshot, EditorError>>,
    },
}

fn transaction(status: TransactionStatus) -> EditorTransaction {
    match status {
        TransactionStatus::Idle => EditorTransaction::Idle,
        TransactionStatus::Active => EditorTransaction::Active,
        TransactionStatus::Failed => EditorTransaction::Failed,
        TransactionStatus::Unknown => EditorTransaction::Unknown,
    }
}

fn fixed_rollback(sql: &str) -> bool {
    let text = sql.trim_ascii();
    text.strip_suffix(';')
        .unwrap_or(text)
        .trim_ascii_end()
        .eq_ignore_ascii_case("ROLLBACK")
}

fn validate_session(session: &Session, recovery: bool) -> Result<(), EditorError> {
    let (major, strings, encoding) = session.editor_dialect().map_err(|_| EditorError::Dialect)?;
    let status = session.transaction_status();
    if status == TransactionStatus::Unknown {
        return Err(EditorError::Closed);
    }
    // ROLLBACK consists entirely of invariant ASCII and has no quoted tokens.
    // It must remain available to unwind SET LOCAL inside a pinned transaction.
    if recovery
        && (15..=18).contains(&major)
        && matches!(
            status,
            TransactionStatus::Active | TransactionStatus::Failed
        )
    {
        return Ok(());
    }
    datastratum_sql_text::validate_dialect(major, strings, &encoding)
        .map_err(|_| EditorError::Dialect)
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("editor state")
    }

    fn snapshot(&self, state: &State) -> EditorSnapshot {
        EditorSnapshot {
            editor_id: self.lease.id().to_string(),
            connection_id: self.connection.profile.to_string(),
            connection_revision: self.revision,
            transaction: state.transaction,
            batch: state.batch.as_ref().map(|batch| batch.view.clone()),
        }
    }

    fn check(
        &self,
        state: &State,
        previous: Option<Uuid>,
        id: Uuid,
        fingerprint: &[u8; 32],
    ) -> Result<bool, EditorError> {
        if state.closed {
            return Err(EditorError::Closed);
        }
        let current = state.batch.as_ref();
        if let Some(batch) = current.filter(|b| b.id == id) {
            if &batch.fingerprint != fingerprint {
                return Err(EditorError::RequestChanged);
            }
            return Ok(true);
        }
        if current.map(|b| b.id) != previous {
            return Err(EditorError::Stale);
        }
        if current.is_some_and(|b| b.view.active) {
            return Err(EditorError::Busy);
        }
        if state.plan.as_ref().is_some_and(PlanReceipt::active) {
            return Err(EditorError::Busy);
        }
        if state.audit_blocked {
            return Err(EditorError::Audit);
        }
        if state.transaction == EditorTransaction::Unknown {
            return Err(EditorError::Closed);
        }
        Ok(false)
    }

    fn check_plan(
        &self,
        state: &State,
        submission: &Submission,
        fingerprint: &[u8; 32],
    ) -> Result<Option<EditorPlanSnapshot>, EditorError> {
        if state.closed {
            return Err(EditorError::Closed);
        }
        if let Some(plan) = state.plan.as_ref().filter(|p| p.id == submission.id) {
            return if plan.fingerprint == *fingerprint {
                Ok(Some(plan.snapshot.clone()))
            } else {
                Err(EditorError::RequestChanged)
            };
        }
        if state.plan.as_ref().map(|p| p.id) != submission.previous {
            return Err(EditorError::Stale);
        }
        if state.batch.as_ref().is_some_and(|b| b.view.active)
            || state.plan.as_ref().is_some_and(PlanReceipt::active)
        {
            return Err(EditorError::Busy);
        }
        if state.audit_blocked {
            return Err(EditorError::Audit);
        }
        match state.transaction {
            EditorTransaction::Unknown => Err(EditorError::Closed),
            EditorTransaction::Failed => Err(EditorError::FailedTransaction),
            _ => Ok(None),
        }
    }

    fn context(&self, id: Uuid) -> OperationContext {
        OperationContext {
            operation_id: id.to_string(),
            connection_id: self.connection.journal.to_string(),
            connection_revision: self.revision,
            session_id: self.lease.id().to_string(),
        }
    }

    fn batch(
        &self,
        id: Uuid,
        fingerprint: [u8; 32],
        scope: EditorScope,
        statements: &[Statement],
    ) -> Batch {
        let mut views = Vec::with_capacity(statements.len());
        let mut outputs = Vec::with_capacity(statements.len());
        for (index, s) in statements.iter().enumerate() {
            views.push(EditorStatement {
                range: EditorRange {
                    from: s.from,
                    to: s.to,
                    start_line: s.start_line,
                    end_line: s.end_line,
                },
                state: EditorState::Queued,
                pages: 0,
                rows: "0".into(),
                retained_rows: None,
                affected_rows: None,
                command_tag: None,
                sqlstate: None,
                message: None,
            });
            outputs.push(Output {
                context: self.context(if index == 0 { id } else { Uuid::new_v4() }),
                columns: Vec::new(),
                described: false,
                first_rows: Vec::new(),
                retained_rows: 0,
            });
        }
        Batch {
            id,
            fingerprint,
            view: EditorBatch {
                id: id.to_string(),
                scope,
                active: true,
                cancel_requested: false,
                history_warning: None,
                statements: views,
            },
            outputs,
        }
    }

    /// Capture the exact active native handle while fencing off subsequent dispatch.
    fn stop(&self, expected: Option<Uuid>, closing: bool) -> Result<EditorSnapshot, EditorError> {
        let (cancel, snapshot) = {
            let mut state = self.lock();
            if let Some(id) = expected
                && state.batch.as_ref().is_none_or(|b| b.id != id)
            {
                return Err(EditorError::Stale);
            }
            state.closed |= closing;
            if closing && let Some(plan) = state.plan.as_mut() {
                plan.native_json = None;
            }
            if closing && let Some(plan) = state.plan.as_mut().filter(|p| p.active()) {
                plan.snapshot.state = EditorPlanState::Cancelling;
                plan.cancel.send_replace(true);
            }
            let cancel = state.native_cancel.clone();
            let mut first_request = false;
            if let Some(batch) = state.batch.as_mut()
                && batch.view.active
            {
                first_request = !batch.view.cancel_requested;
                batch.view.cancel_requested = true;
                if first_request && let Some((id, _)) = &cancel {
                    for (view, output) in batch.view.statements.iter_mut().zip(&batch.outputs) {
                        if output.context.operation_id == id.to_string() {
                            view.state = EditorState::Cancelling;
                            break;
                        }
                    }
                }
            }
            (cancel.filter(|_| first_request), self.snapshot(&state))
        };
        if let Some((id, cancel)) = cancel {
            let activity = self.activity.clone();
            // Neither database cancellation nor its observation waits on the busy session.
            self.runtime.spawn(async move {
                let _ = tokio::join!(cancel.request(), worker::audit_cancelling(&activity, id));
            });
        }
        Ok(snapshot)
    }
}

impl Handle {
    fn stop(&self) {
        let _ = self.shared.stop(None, true);
        self.shutdown.send_replace(true);
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Editor {
    pub async fn new(
        native: Session,
        connection: Uuid,
        revision: u32,
        activity: Activity,
        results: EditorResults,
    ) -> Result<Self, EditorError> {
        Self::create(native, connection.into(), revision, activity, results, None).await
    }

    pub async fn new_guarded(
        native: Session,
        connection: impl Into<EditorConnection>,
        revision: u32,
        activity: Activity,
        results: EditorResults,
        guard: EditorGuard,
    ) -> Result<Self, EditorError> {
        Self::create(
            native,
            connection.into(),
            revision,
            activity,
            results,
            Some(guard),
        )
        .await
    }

    async fn create(
        native: Session,
        connection: EditorConnection,
        revision: u32,
        activity: Activity,
        results: EditorResults,
        guard: Option<EditorGuard>,
    ) -> Result<Self, EditorError> {
        validate_session(&native, false)?;
        let lease = Arc::new(
            activity
                .record(|j| j.register_session())
                .await
                .map_err(|_| EditorError::Audit)?,
        );
        let state = State {
            transaction: transaction(native.transaction_status()),
            batch: None,
            admitting: false,
            plan: None,
            native_cancel: None,
            closed: false,
            audit_blocked: false,
        };
        let shared = Arc::new(Shared {
            runtime: tokio::runtime::Handle::current(),
            connection,
            revision,
            replay_salt: Uuid::new_v4(),
            lease,
            activity,
            results,
            guard,
            state: Mutex::new(state),
        });
        let (commands, receiver) = mpsc::channel(1);
        let (shutdown, closing) = watch::channel(false);
        let (done, finished) = watch::channel(None);
        tokio::spawn(worker::serve(
            native,
            shared.clone(),
            receiver,
            closing,
            done,
        ));
        Ok(Self(Arc::new(Handle {
            shared,
            commands,
            shutdown,
            finished,
        })))
    }

    pub fn editor_id(&self) -> Uuid {
        self.0.shared.lease.id()
    }

    pub fn session_id(&self) -> Uuid {
        self.0.shared.lease.id()
    }

    pub fn peek(&self) -> EditorSnapshot {
        self.0.shared.snapshot(&self.0.shared.lock())
    }

    pub async fn start(
        &self,
        previous: Option<Uuid>,
        id: Uuid,
        source: String,
        start: u32,
        end: u32,
        scope: EditorScope,
    ) -> Result<EditorSnapshot, EditorError> {
        self.start_bound(previous, id, source, start, end, scope, Vec::new())
            .await
    }

    /// Accept an immutable document, range and set of exact PostgreSQL text parameters.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_bound(
        &self,
        previous: Option<Uuid>,
        id: Uuid,
        source: String,
        start: u32,
        end: u32,
        scope: EditorScope,
        bindings: Vec<EditorBinding>,
    ) -> Result<EditorSnapshot, EditorError> {
        self.start_within(previous, id, source, start, end, scope, bindings, None)
            .await
    }

    /// As [`Self::start_bound`], with a statement time limit. `None` lets each
    /// statement run until it ends or the operator cancels it.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_within(
        &self,
        previous: Option<Uuid>,
        id: Uuid,
        source: String,
        start: u32,
        end: u32,
        scope: EditorScope,
        bindings: Vec<EditorBinding>,
        time_limit: Option<std::time::Duration>,
    ) -> Result<EditorSnapshot, EditorError> {
        self.submit(
            Submission {
                previous,
                id,
                source,
                start,
                end,
                scope,
                bindings: Bindings::new(bindings)?,
                time_limit,
            },
            None,
        )
        .await
    }

    pub async fn start_export(
        &self,
        input: QueryRunSource,
        sink: QueryExportSink,
    ) -> Result<EditorSnapshot, EditorError> {
        let previous = input
            .previous_run_id
            .as_deref()
            .map(Uuid::parse_str)
            .transpose()
            .map_err(|_| EditorError::Stale)?;
        let id = Uuid::parse_str(sink.run_id()).map_err(|_| EditorError::Stale)?;
        self.submit(
            Submission {
                previous,
                id,
                source: input.sql,
                start: input.start,
                end: input.end,
                scope: if input.start == input.end {
                    EditorScope::Statement
                } else {
                    EditorScope::Selection
                },
                bindings: Bindings::new(input.bindings)?,
                // An export has no total deadline. The export job checks that
                // rows keep arriving and offers Cancel.
                time_limit: None,
            },
            Some(sink),
        )
        .await
    }

    pub fn review_export(&self, input: &QueryRunSource) -> Result<String, EditorError> {
        let scope = if input.start == input.end {
            Scope::Statement
        } else {
            Scope::Selection
        };
        let statements = datastratum_sql_text::plan(&input.sql, input.start, input.end, scope)?;
        let [statement] = statements.as_slice() else {
            return Err(EditorError::ExportStatement);
        };
        Bindings::new(input.bindings.clone())?.check_scope(&statements)?;
        let current = self.0.shared.lock();
        if current.closed
            || current.transaction == EditorTransaction::Unknown
            || current
                .batch
                .as_ref()
                .is_some_and(|batch| batch.view.active)
        {
            return Err(EditorError::Busy);
        }
        if current.batch.as_ref().map(|batch| batch.view.id.as_str())
            != input.previous_run_id.as_deref()
        {
            return Err(EditorError::Stale);
        }
        Ok(statement.source_sql().to_owned())
    }

    async fn submit(
        &self,
        submission: Submission,
        export: Option<QueryExportSink>,
    ) -> Result<EditorSnapshot, EditorError> {
        if submission.source.len() > datastratum_sql_text::MAX_SQL_BYTES {
            return Err(EditorError::Source(datastratum_sql_text::Error::TooLarge));
        }
        let (previous, id) = (submission.previous, submission.id);
        let mut fingerprint = submission.fingerprint(self.0.shared.replay_salt);
        if export.is_some() {
            fingerprint = Sha256::digest([fingerprint.as_slice(), b"query export"].concat()).into();
        }
        let (response, ticket) = oneshot::channel();
        {
            let mut state = self.0.shared.lock();
            if self.0.shared.check(&state, previous, id, &fingerprint)? {
                return Ok(self.0.shared.snapshot(&state));
            }
            self.enqueue(
                &mut state,
                Request::Run {
                    submission,
                    fingerprint,
                    response,
                    export,
                },
            )?;
        }
        ticket.await.map_err(|_| EditorError::Closed)?
    }

    pub async fn check_export_owner(&self) -> Result<(), EditorError> {
        if self.0.shared.lock().closed {
            return Err(EditorError::Closed);
        }
        worker::verify_guard(&self.0.shared).await
    }

    pub fn completed_output(
        &self,
        run: Uuid,
        statement: u32,
    ) -> Result<(Vec<Column>, u64, u32, bool), EditorError> {
        let state = self.0.shared.lock();
        if state.closed {
            return Err(EditorError::Closed);
        }
        let batch = state
            .batch
            .as_ref()
            .filter(|batch| batch.id == run && !batch.view.active)
            .ok_or(EditorError::Stale)?;
        let output = batch
            .outputs
            .get(statement as usize)
            .filter(|output| output.described && !output.columns.is_empty())
            .ok_or(EditorError::Page)?;
        let receipt = &batch.view.statements[statement as usize];
        if receipt.state != EditorState::Completed {
            return Err(EditorError::Page);
        }
        Ok((
            output.columns.clone(),
            output.retained_rows,
            receipt.pages,
            receipt.rows.parse::<u64>().ok() == Some(output.retained_rows),
        ))
    }

    fn enqueue(&self, state: &mut State, request: Request) -> Result<(), EditorError> {
        if state.admitting {
            return Err(EditorError::Busy);
        }
        self.0
            .commands
            .try_send(request)
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => EditorError::Busy,
                mpsc::error::TrySendError::Closed(_) => EditorError::Closed,
            })?;
        state.admitting = true;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn estimate(
        &self,
        previous: Option<Uuid>,
        id: Uuid,
        source: String,
        start: u32,
        end: u32,
        scope: EditorScope,
        bindings: Vec<EditorBinding>,
    ) -> Result<EditorPlanSnapshot, EditorError> {
        if source.len() > datastratum_sql_text::MAX_SQL_BYTES {
            return Err(datastratum_sql_text::Error::TooLarge.into());
        }
        let submission = Submission {
            previous,
            id,
            source,
            start,
            end,
            scope,
            bindings: Bindings::new(bindings)?,
            time_limit: None,
        };
        let fingerprint = submission.fingerprint(self.0.shared.replay_salt);
        let (response, ticket) = oneshot::channel();
        {
            let mut state = self.0.shared.lock();
            if let Some(receipt) = self
                .0
                .shared
                .check_plan(&state, &submission, &fingerprint)?
            {
                return Ok(receipt);
            }
            self.enqueue(
                &mut state,
                Request::Estimate {
                    submission,
                    fingerprint,
                    response,
                },
            )?;
        }
        ticket.await.map_err(|_| EditorError::Closed)?
    }

    pub fn plan_status(&self) -> Option<EditorPlanSnapshot> {
        self.0
            .shared
            .lock()
            .plan
            .as_ref()
            .map(|p| p.snapshot.clone())
    }

    /// Explicit expert inspection of the most recent completed estimate only.
    pub fn plan_native_json(&self, id: Uuid) -> Result<String, EditorError> {
        let state = self.0.shared.lock();
        if state.closed || state.transaction == EditorTransaction::Unknown {
            return Err(EditorError::Closed);
        }
        state
            .plan
            .as_ref()
            .filter(|p| p.id == id && p.snapshot.state == EditorPlanState::Completed)
            .and_then(|p| p.native_json.clone())
            .ok_or(EditorError::Stale)
    }

    pub async fn cancel_plan(&self, id: Uuid) -> Result<EditorPlanSnapshot, EditorError> {
        let mut state = self.0.shared.lock();
        if state.closed {
            return Err(EditorError::Closed);
        }
        let plan = state
            .plan
            .as_mut()
            .filter(|p| p.id == id)
            .ok_or(EditorError::Stale)?;
        if plan.active() {
            plan.snapshot.state = EditorPlanState::Cancelling;
            plan.cancel.send_replace(true);
        }
        Ok(plan.snapshot.clone())
    }

    pub async fn cancel(&self, run: Uuid) -> Result<EditorSnapshot, EditorError> {
        self.0.shared.stop(Some(run), false)
    }

    pub async fn page(
        &self,
        run: Uuid,
        statement: u32,
        index: u32,
    ) -> Result<EditorPage, EditorError> {
        let (context, columns, first) = {
            let state = self.0.shared.lock();
            if state.closed {
                return Err(EditorError::Closed);
            }
            let batch = state
                .batch
                .as_ref()
                .filter(|batch| batch.id == run)
                .ok_or(EditorError::Stale)?;
            let pos = statement as usize;
            let output = batch.outputs.get(pos).ok_or(EditorError::Page)?;
            let view = &batch.view.statements[pos];
            if index == 0 && output.described && view.rows == "0" && output.first_rows.is_empty() {
                return Ok(EditorPage {
                    columns: output.columns.clone(),
                    page: ResultPage {
                        rows: vec![],
                        encoded_bytes: 2,
                    },
                    first_row: "1".into(),
                    page_count: None,
                });
            }
            let first = *output
                .first_rows
                .get(index as usize)
                .ok_or(EditorError::Page)?;
            (output.context.clone(), output.columns.clone(), first)
        };
        let page = self
            .0
            .shared
            .results
            .access(move |store| store.page(&context, index as usize))
            .await
            .map_err(|_| EditorError::Page)?;
        {
            let state = self.0.shared.lock();
            if state.closed || state.batch.as_ref().is_none_or(|b| b.id != run) {
                return Err(EditorError::Stale);
            }
        }
        Ok(EditorPage {
            columns,
            page,
            first_row: first.to_string(),
            page_count: None,
        })
    }

    pub async fn page_sized(
        &self,
        run: Uuid,
        statement: u32,
        index: u32,
        size: usize,
    ) -> Result<EditorPage, EditorError> {
        if !EDITOR_PAGE_SIZES.contains(&size) {
            return Err(EditorError::Page);
        }
        let (context, columns) = {
            let state = self.0.shared.lock();
            if state.closed {
                return Err(EditorError::Closed);
            }
            let batch = state
                .batch
                .as_ref()
                .filter(|batch| batch.id == run)
                .ok_or(EditorError::Stale)?;
            let output = batch
                .outputs
                .get(statement as usize)
                .ok_or(EditorError::Page)?;
            if !output.described {
                return Err(EditorError::Page);
            }
            (output.context.clone(), output.columns.clone())
        };
        let (range, page) = self
            .0
            .shared
            .results
            .access(move |store| store.editor_page(&context, index as usize, size))
            .await
            .map_err(|_| EditorError::Page)?;
        let state = self.0.shared.lock();
        if state.closed || state.batch.as_ref().is_none_or(|batch| batch.id != run) {
            return Err(EditorError::Stale);
        }
        Ok(EditorPage {
            columns,
            page,
            first_row: (range.rows.start + 1).to_string(),
            page_count: Some(range.page_count),
        })
    }

    /// Send close's stop now, without waiting: the running statement's cancel
    /// is requested and no further statement is dispatched. [`Self::close`]
    /// then waits for the worker to end.
    pub fn begin_close(&self) {
        self.0.stop();
    }

    pub async fn close(&self) -> Result<(), EditorError> {
        self.0.stop();
        let mut finished = self.0.finished.clone();
        let observed = *finished
            .wait_for(Option::is_some)
            .await
            .map_err(|_| EditorError::Worker)?;
        observed.ok_or(EditorError::Worker)?
    }
}

#[cfg(all(test, feature = "fixtures"))]
mod tests;
