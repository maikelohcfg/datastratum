//! Editor commands execute once on a private, non-reconnecting verified session.
mod results;
pub(crate) mod values;
use super::{Error, Failure, IO_TIMEOUT, MysqlConnection, Report, observe, validate};
use datastratum_core::{Column, QueryExportChunk, QueryExportSink};
use mysql_async::{Conn, Opts, Row, Value, consts::StatusFlags, prelude::Queryable};
pub use results::{BATCH_BYTES as EDITOR_BATCH_BYTES, RetainedRows};
use std::{fmt, path::Path, sync::Arc, time::Duration};
use tokio::{
    sync::Mutex,
    time::{sleep, timeout},
};
use uuid::Uuid;

pub const MAX_STATEMENT_BYTES: usize = 1024 * 1024;
const MAX_ROWS: usize = 2_000_000;
const MAX_COLUMNS: usize = 256;
const MAX_SETS: usize = 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionState {
    pub database: String,
    pub sql_mode: String,
    pub autocommit: bool,
    pub in_transaction: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorFailure {
    Rejected,
    Database,
    Interrupted,
    /// The statement reached its time limit and the editor's KILL QUERY
    /// stopped it on the server.
    TimeLimit,
    Unknown,
    ResultPacketTooLarge,
    StateUnavailable,
    Control,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditorError {
    pub kind: EditorFailure,
    pub code: Option<u16>,
    pub sqlstate: Option<String>,
}
impl EditorError {
    fn new(kind: EditorFailure) -> Self {
        Self {
            kind,
            code: None,
            sqlstate: None,
        }
    }
    fn driver(error: mysql_async::Error, fallback: EditorFailure) -> Self {
        if fallback == EditorFailure::Unknown && super::restricted_read::packet_too_large(&error) {
            return Self::new(EditorFailure::ResultPacketTooLarge);
        }
        let native = Error::from_driver(error, Failure::Unavailable);
        let kind = match native.code {
            Some(1927 | 2006 | 2013 | 4031) if fallback == EditorFailure::Unknown => {
                EditorFailure::Unknown
            }
            Some(1317) if fallback != EditorFailure::Control => EditorFailure::Interrupted,
            Some(_) if matches!(fallback, EditorFailure::Rejected | EditorFailure::Unknown) => {
                EditorFailure::Database
            }
            _ => fallback,
        };
        Self {
            kind,
            code: native.code,
            sqlstate: native.sqlstate,
        }
    }
}
impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            EditorFailure::Rejected => "The statement was not dispatched.",
            // Never echo arbitrary server error text. It can contain SQL, identifiers and values.
            EditorFailure::Database => match self.code {
                Some(1046) => "Choose a database in Explorer and open a query there.",
                Some(1054) => "A column could not be found. Check its name and the table alias.",
                Some(1062) => "This value conflicts with a unique key. Check the existing row before trying again.",
                Some(1064) => "Check the SQL syntax in this statement, including quotes and parentheses.",
                Some(1146) => "This table could not be found. Check its name and the selected database.",
                Some(1242) => "A subquery returned more than one row. Check that it returns a single value.",
                _ => "The server rejected the statement.",
            },
            EditorFailure::Interrupted if self.code.is_none() => {
                "The cancellation stopped the statement before dispatch."
            }
            // A CALL's inner statements commit one by one, so only the one that
            // was running is undone.
            EditorFailure::Interrupted => {
                "The server interrupted the statement. If it called a stored procedure, the procedure's statements that had already finished keep their changes."
            }
            EditorFailure::TimeLimit => {
                "The statement reached its time limit and was stopped on the server. If it called a stored procedure, the procedure's statements that had already finished keep their changes."
            }
            EditorFailure::Unknown => {
                "The terminal reply was lost. The statement outcome is unknown."
            }
            EditorFailure::ResultPacketTooLarge => {
                "A result packet exceeded the editor’s packet limit. The editor session closed before the final reply. Verify any possible effects on a fresh session before retrying."
            }
            EditorFailure::StateUnavailable => {
                "The editor could not confirm its database, SQL mode, or session state."
            }
            EditorFailure::Control => {
                "The cancellation request could not be confirmed on the owning session."
            }
        })
    }
}
impl std::error::Error for EditorError {}

#[derive(Debug, Default)]
pub struct NativeSet {
    pub columns: Vec<Column>,
    pub rows: RetainedRows,
    pub limited: bool,
    pub incomplete: bool,
    pub storage_unavailable: bool,
}
#[derive(Debug, Default)]
pub struct StatementOutcome {
    pub sets: Vec<NativeSet>,
    pub affected_rows: Option<u64>,
    pub limited: bool,
    pub state: Option<SessionState>,
    pub error: Option<EditorError>,
    pub retained_bytes: usize,
    /// The editor stopped this plain read on the server once its result
    /// reached the display cap: it ended with 1317 after the editor's own
    /// KILL QUERY. `error` still holds the interruption.
    pub stopped_at_cap: bool,
}

async fn session_state(conn: &mut Conn, database: &str) -> Result<SessionState, EditorError> {
    const READ: &str = "SELECT DATABASE(), @@session.sql_mode, @@session.autocommit, @@session.character_set_client, @@session.character_set_connection, @@session.character_set_results";
    let invalid = || EditorError::new(EditorFailure::StateUnavailable);
    let rows: Vec<Row> = conn
        .query(READ)
        .await
        .map_err(|e| EditorError::driver(e, EditorFailure::StateUnavailable))?;
    let [row] = rows.as_slice() else {
        return Err(invalid());
    };
    let string = |idx| match row.as_ref(idx) {
        Some(Value::Bytes(v)) if v.len() <= 4096 => std::str::from_utf8(v).ok(),
        _ => None,
    };
    let mode = string(1).ok_or_else(invalid)?;
    if string(0) != Some(database)
        || !(3..6).all(|i| string(i) == Some("utf8mb4"))
        || !mode
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b','))
    {
        return Err(invalid());
    }
    let flags = conn.last_ok_packet().ok_or_else(invalid)?.status_flags();
    let autocommit = flags.contains(StatusFlags::SERVER_STATUS_AUTOCOMMIT);
    if string(2) != Some(if autocommit { "1" } else { "0" }) {
        return Err(invalid());
    }
    Ok(SessionState {
        database: database.to_owned(),
        sql_mode: mode.to_owned(),
        autocommit,
        in_transaction: flags.contains(StatusFlags::SERVER_STATUS_IN_TRANS),
    })
}

/// How a statement under a time limit ended.
enum Ended {
    Answered(Result<(), EditorError>),
    /// It reached the limit and then answered, before or after the KILL QUERY.
    Limited(Result<(), EditorError>),
    /// No answer could be had, so the session is retired.
    Lost,
}

struct Active {
    operation: Uuid,
    marker: String,
    dispatched: bool,
    /// Set while the server prepares the statement. A prepare can wait on a
    /// metadata lock; KILL QUERY then ends it.
    preparing: bool,
    veto: bool,
    kill_sent: bool,
    kill_unconfirmed: bool,
}

/// A process-list row: ID, whether `INFO` starts with the marker, `COMMAND`,
/// and the holder of the editor session's lock.
type Seen = (u32, Option<i64>, Option<String>, Option<u64>);

#[derive(Clone)]
pub struct EditorCancel {
    opts: Opts,
    // A control connection reuses these options, including any SSH forward.
    _forward: Option<std::sync::Arc<datastratum_ssh::Forward>>,
    report: Report,
    thread: u32,
    /// A named lock the editor session holds for its whole life, taken when
    /// the server reported that session's own connection ID as `thread`. The
    /// lock's holder proves, on whatever server the control connection
    /// reaches, which thread is the editor session.
    identity: Option<Arc<str>>,
    slot: Arc<std::sync::Mutex<Option<Active>>>,
    control_gate: Arc<Mutex<()>>,
}

impl EditorCancel {
    pub(super) fn for_connection(client: &MysqlConnection) -> Self {
        Self {
            opts: client.conn.opts().clone(),
            _forward: client.forward.clone(),
            report: client.report.clone(),
            thread: client.conn.id(),
            identity: None,
            slot: Default::default(),
            control_gate: Default::default(),
        }
    }

    pub(super) fn marker(&self, operation: Uuid) -> Option<String> {
        self.slot()
            .as_ref()
            .filter(|active| active.operation == operation)
            .map(|active| active.marker.clone())
    }

    pub(super) async fn settle(&self, operation: Uuid) -> (bool, bool) {
        let _guard = self.control_gate.lock().await;
        let mut slot = self.slot();
        if slot
            .as_ref()
            .is_some_and(|active| active.operation == operation)
            && let Some(active) = slot.take()
        {
            return (active.kill_unconfirmed, active.kill_sent || active.veto);
        }
        (false, false)
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Active>> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn arm(&self, operation: Uuid) -> Result<(), EditorError> {
        let mut slot = self.slot();
        if slot.is_some() {
            return Err(EditorError::new(EditorFailure::Rejected));
        }
        *slot = Some(Active {
            operation,
            marker: format!("/*ds_editor_{}*/ ", Uuid::new_v4().simple()),
            dispatched: false,
            preparing: false,
            veto: false,
            kill_sent: false,
            kill_unconfirmed: false,
        });
        Ok(())
    }

    async fn preparing(&self, operation: Uuid, preparing: bool) {
        let _guard = self.control_gate.lock().await;
        if let Some(active) = self.slot().as_mut().filter(|a| a.operation == operation) {
            active.preparing = preparing;
        }
    }

    pub(super) fn dispatch(&self, operation: Uuid) -> Result<(), EditorError> {
        let mut slot = self.slot();
        let active = slot
            .as_mut()
            .filter(|a| a.operation == operation && !a.dispatched)
            .ok_or_else(|| EditorError::new(EditorFailure::Rejected))?;
        if active.veto {
            return Err(EditorError::new(EditorFailure::Interrupted));
        }
        active.dispatched = true;
        Ok(())
    }

    /// A KILL QUERY for this operation was sent, or is being sent, and the
    /// server has not yet answered it.
    fn kill_in_flight(&self, operation: Uuid) -> bool {
        self.slot()
            .as_ref()
            .is_some_and(|a| a.operation == operation && a.kill_unconfirmed)
    }

    pub async fn request(&self, operation: Uuid) -> Result<bool, EditorError> {
        self.send(operation, false).await
    }

    /// Stop a plain read at the display cap. `Ok(true)` only when this call
    /// sent the KILL QUERY, so a stop is never confused with the operator's
    /// Cancel or another session's KILL.
    async fn request_stop(&self, operation: Uuid) -> Result<bool, EditorError> {
        self.send(operation, true).await
    }

    async fn send(&self, operation: Uuid, cap: bool) -> Result<bool, EditorError> {
        let expected = {
            let mut slot = self.slot();
            let Some(a) = slot.as_mut().filter(|a| a.operation == operation) else {
                return Ok(false);
            };
            if a.kill_sent {
                return Ok(!cap);
            }
            if !a.dispatched {
                // The statement is never executed after this. A prepare that is
                // running, for example waiting on a metadata lock, is also ended.
                a.veto = true;
                if !a.preparing {
                    return Ok(false);
                }
            }
            a.marker.clone()
        };
        let deadline = tokio::time::Instant::now() + IO_TIMEOUT;
        let unavailable = || EditorError::new(EditorFailure::Control);
        let mut control = tokio::time::timeout_at(deadline, Conn::new(self.opts.clone()))
            .await
            .map_err(|_| unavailable())?
            .map_err(|e| EditorError::driver(e, EditorFailure::Control))?;
        let result = tokio::time::timeout_at(
            deadline,
            self.verify_and_cancel(&mut control, operation, &expected, cap),
        )
        .await
        .unwrap_or_else(|_| Err(unavailable()));
        let _ = timeout(IO_TIMEOUT, control.disconnect()).await;
        result
    }

    async fn verify_and_cancel(
        &self,
        control: &mut Conn,
        operation: Uuid,
        expected: &str,
        cap: bool,
    ) -> Result<bool, EditorError> {
        let reject = || EditorError::new(EditorFailure::Control);
        let observed = observe(control).await.map_err(|_| reject())?;
        let identity = validate(
            self.report.family.ok_or_else(reject)?,
            self.report.database.as_deref().ok_or_else(reject)?,
            observed,
        )
        .map_err(|_| reject())?;
        if identity != self.report || control.id() == self.thread {
            return Err(reject());
        }
        loop {
            // The execution cannot hand the socket to its state probe or to the
            // next statement during this compare/send interval.
            let guard = self.control_gate.lock().await;
            {
                let slot = self.slot();
                let Some(active) = slot
                    .as_ref()
                    .filter(|a| a.operation == operation && a.marker == expected)
                else {
                    return Ok(false);
                };
                if active.kill_unconfirmed {
                    return Err(reject());
                }
                if active.kill_sent {
                    return Ok(!cap);
                }
                if !active.dispatched && !active.preparing {
                    // The prepare ended and the veto keeps the statement from running.
                    return Ok(false);
                }
            }
            let target = match self.identity.as_deref() {
                None => {
                    let found:Option<u32>=control.exec_first(
                        "SELECT ID FROM information_schema.PROCESSLIST WHERE ID=? AND LEFT(CAST(INFO AS BINARY),?)=CAST(? AS BINARY)",
                        (self.thread,expected.len() as u32,expected.as_bytes()),
                    ).await.map_err(|e|EditorError::driver(e,EditorFailure::Control))?;
                    // The server-reported thread ID and private per-execution marker
                    // must both match on this physical backend, including behind a router.
                    found == Some(self.thread)
                }
                Some(lock) => {
                    let found:Option<Seen>=control.exec_first(
                        "SELECT ID, LEFT(CAST(INFO AS BINARY),?)=CAST(? AS BINARY), COMMAND, IS_USED_LOCK(?) FROM information_schema.PROCESSLIST WHERE ID=?",
                        (expected.len() as u32,expected.as_bytes(),lock,self.thread),
                    ).await.map_err(|e|EditorError::driver(e,EditorFailure::Control))?;
                    found.filter(|(id, ..)| *id == self.thread).is_some_and(
                        |(_, marked, command, holder)| {
                            // The marker matches, as above.
                            marked == Some(1)
                            // Inside a stored procedure, function or trigger the
                            // process list shows the routine's current statement,
                            // not the marked one. The thread is then known by the
                            // editor session's lock: on this server its holder is
                            // that session, which runs only this dispatched
                            // statement until the control gate is released. The
                            // display-cap stop keeps to the marker.
                            || (!cap
                                && holder == Some(u64::from(self.thread))
                                && matches!(command.as_deref(), Some("Query" | "Execute"))
                                && self
                                    .slot()
                                    .as_ref()
                                    .is_some_and(|a| a.operation == operation && a.dispatched))
                        },
                    )
                }
            };
            if target {
                if let Some(active) = self.slot().as_mut() {
                    active.kill_unconfirmed = true;
                }
                let killed = control
                    .query_drop(format!("KILL QUERY {}", self.thread))
                    .await;
                if let Some(active) = self.slot().as_mut() {
                    active.kill_unconfirmed = killed.as_ref().is_err_and(|e| e.is_fatal());
                    active.kill_sent = killed.is_ok();
                }
                killed.map_err(|e| EditorError::driver(e, EditorFailure::Control))?;
                return Ok(true);
            }
            drop(guard);
            sleep(Duration::from_millis(25)).await;
        }
    }
}

pub struct MysqlEditor {
    client: MysqlConnection,
    state: SessionState,
    cancel: EditorCancel,
    /// The statement time limit for editor runs. `None` waits as long as the
    /// statement runs; Cancel stays available.
    time_limit: Option<Duration>,
}
/// GET_LOCK's answer, the lock's holder, and the server's own ID for the session.
type Taken = (Option<i64>, Option<u64>, u64);

/// Take a named lock that only this session holds and check that the server
/// reports the session's own connection ID as its holder. Without it, the
/// editor stops only statements it can see by their marker.
///
/// A server error leaves the session usable and the open goes on without the
/// lock. A lock taken but not kept (another ID, as behind a proxy) is released.
/// A query the server does not answer fails the open at once, so that a
/// silent server does not add the state check's wait to this one.
async fn identity_lock(conn: &mut Conn) -> Result<Option<Arc<str>>, EditorError> {
    let silent = || EditorError::new(EditorFailure::StateUnavailable);
    let name = format!("datastratum_editor_{}", Uuid::new_v4().simple());
    // The name is ASCII letters, digits and underscores only.
    let taken: Result<Option<Taken>, _> = timeout(
        IO_TIMEOUT,
        conn.query_first(format!(
            "SELECT GET_LOCK('{name}', 0), IS_USED_LOCK('{name}'), CONNECTION_ID()"
        )),
    )
    .await
    .map_err(|_| silent())?;
    let Ok(Some((got, holder, server))) = taken else {
        return Ok(None);
    };
    let id = u64::from(conn.id());
    if (got, holder, server) == (Some(1), Some(id), id) {
        return Ok(Some(name.into()));
    }
    if got == Some(1) {
        // A held lock would also pin the backend connection under ProxySQL.
        timeout(
            IO_TIMEOUT,
            conn.query_drop(format!("DO RELEASE_LOCK('{name}')")),
        )
        .await
        .map_err(|_| silent())?
        .ok();
    }
    Ok(None)
}

impl MysqlConnection {
    pub async fn into_editor(mut self) -> Result<MysqlEditor, EditorError> {
        let database = self
            .report
            .database
            .as_deref()
            .ok_or_else(|| EditorError::new(EditorFailure::StateUnavailable))?;
        // Before the state check, which fails if this left the session unusable.
        let identity = identity_lock(&mut self.conn).await;
        let state = match &identity {
            Err(error) => Err(error.clone()),
            Ok(_) => timeout(IO_TIMEOUT, session_state(&mut self.conn, database))
                .await
                .map_err(|_| EditorError::new(EditorFailure::StateUnavailable))
                .and_then(|r| r),
        };
        let state = match state {
            Ok(s) if self.usable => s,
            r => {
                let _ = self.close().await;
                return Err(r
                    .err()
                    .unwrap_or_else(|| EditorError::new(EditorFailure::StateUnavailable)));
            }
        };
        let mut cancel = EditorCancel::for_connection(&self);
        cancel.identity = identity.ok().flatten();
        Ok(MysqlEditor {
            client: self,
            state,
            cancel,
            time_limit: None,
        })
    }
}

struct Retention {
    rows: usize,
    remaining: usize,
}
impl Retention {
    fn can_retain(&self, set: &mut NativeSet, row: &Row, fields: &[mysql_async::Column]) -> bool {
        set.limited |= self.rows >= MAX_ROWS || row.len() != fields.len();
        !set.limited
    }

    async fn retain(&mut self, set: &mut NativeSet, row: results::EncodedRow, directory: &Path) {
        let bytes = row.bytes.len() + 4;
        if bytes > self.remaining {
            set.limited = true;
            return;
        }
        match set.rows.append(directory, row).await {
            Ok(true) => {
                self.rows += 1;
                self.remaining -= bytes;
            }
            Ok(false) => set.limited = true,
            Err(_) => {
                set.limited = true;
                set.storage_unavailable = true;
            }
        }
    }
}

struct ExportStream<'a> {
    sink: &'a QueryExportSink,
    started: bool,
    failure: Option<String>,
    page: Vec<datastratum_core::Row>,
    bytes: usize,
    /// When the first row of the current page arrived.
    first: Option<std::time::Instant>,
}

impl ExportStream<'_> {
    async fn send(&mut self, event: QueryExportChunk) {
        if self.failure.is_none() {
            self.failure = tokio::select! {
                biased;
                _ = self.sink.cancelled() => Some("Cancellation requested.".into()),
                sent = self.sink.send(event) => sent.err(),
            };
        }
    }

    async fn set(&mut self, columns: &[Column]) {
        self.started = true;
        self.send(QueryExportChunk::Columns(columns.to_vec())).await;
    }

    async fn add(&mut self, row: datastratum_core::Row, sizes: &[usize]) {
        const PAGE_ROWS: usize = 256;
        const PAGE_BYTES: usize = 2 * 1024 * 1024;
        let bytes = sizes.iter().sum::<usize>() + row.len() * 128;
        if !self.page.is_empty() && self.bytes + bytes > PAGE_BYTES {
            self.flush().await;
        }
        if self.failure.is_none() {
            self.page.push(row);
            self.bytes += bytes;
            self.first.get_or_insert_with(std::time::Instant::now);
            if self.page.len() >= PAGE_ROWS || self.bytes >= PAGE_BYTES {
                self.flush().await;
            }
        }
    }

    /// When the waiting page must be sent although it is not full.
    fn send_at(&self) -> Option<std::time::Instant> {
        Some(self.first? + datastratum_core::EXPORT_PAGE_WAIT)
    }

    async fn flush(&mut self) {
        if !self.page.is_empty() {
            let page = std::mem::take(&mut self.page);
            self.bytes = 0;
            self.first = None;
            self.send(QueryExportChunk::Rows(page)).await;
        }
    }
}

/// A plain read that the server may be asked to stop once its result reaches
/// the display cap.
struct CapStop<'a> {
    cancel: &'a EditorCancel,
    operation: Uuid,
    requested: Option<tokio::task::JoinHandle<Result<bool, EditorError>>>,
    /// Set when the statement ended with 1317 after this stop sent its KILL.
    stopped: bool,
}

impl CapStop<'_> {
    fn reached(&mut self) {
        if self.requested.is_none() {
            let cancel = self.cancel.clone();
            let operation = self.operation;
            // Keep reading while the control connection sends KILL QUERY: the
            // server may be blocked writing rows this socket has not read yet.
            self.requested = Some(tokio::spawn(
                async move { cancel.request_stop(operation).await },
            ));
        }
    }

    /// Whether a 1317 that ended the statement came from this stop.
    async fn confirm(&mut self) -> bool {
        if let Some(request) = self.requested.take() {
            self.stopped = matches!(request.await, Ok(Ok(true)));
        }
        self.stopped
    }
}

async fn execute_prepared(
    conn: &mut Conn,
    stmt: &mysql_async::Statement,
    out: &mut StatementOutcome,
    mut budget: Retention,
    directory: &Path,
    mut stream: Option<&mut ExportStream<'_>>,
    mut stop: Option<&mut CapStop<'_>>,
) -> Result<(), mysql_async::Error> {
    let mut result = conn.exec_iter(stmt, ()).await?;
    let initial = budget.remaining;
    loop {
        let fields = result.columns().unwrap_or_default();
        if fields.is_empty() {
            out.affected_rows = Some(result.affected_rows());
            result.next().await?;
        } else {
            let mut set = NativeSet::default();
            let keep = out.sets.len() < MAX_SETS;
            let mut export_set = stream
                .as_deref_mut()
                .filter(|s| !s.started && s.failure.is_none());
            let columns = if fields.len() <= MAX_COLUMNS && (keep || export_set.is_some()) {
                fields.iter().map(values::descriptor).collect()
            } else {
                Vec::new()
            };
            if let Some(stream) = export_set.as_deref_mut() {
                if fields.len() > MAX_COLUMNS {
                    stream.failure.get_or_insert_with(|| {
                        "The query returned too many columns to export.".into()
                    });
                } else {
                    stream.set(&columns).await;
                }
            }
            if fields.len() > MAX_COLUMNS || !keep {
                set.limited = true;
            } else {
                let size = serde_json::to_vec(&columns)
                    .expect("native column metadata serializes")
                    .len();
                if size > budget.remaining || !set.rows.reserve_metadata(size) {
                    set.limited = true;
                } else {
                    budget.remaining -= size;
                    set.columns = columns;
                }
            }
            let end = loop {
                // An export sends a waiting page on a timer, so rows that arrive
                // far apart are not held until the next one. The read of the next
                // row is kept and polled again afterwards, never dropped: it can
                // be partway through the packets of the next result set.
                let next_row = {
                    let next = result.next();
                    tokio::pin!(next);
                    loop {
                        let Some(at) = export_set.as_deref().and_then(ExportStream::send_at) else {
                            break next.await;
                        };
                        tokio::select! {
                            biased;
                            row = &mut next => break row,
                            () = tokio::time::sleep_until(at.into()) => {
                                if let Some(stream) = export_set.as_deref_mut() {
                                    stream.flush().await;
                                }
                            }
                        }
                    }
                };
                match next_row {
                    Ok(Some(row)) => {
                        let retain = budget.can_retain(&mut set, &row, &fields);
                        if let Some(stream) =
                            export_set.as_deref_mut().filter(|s| s.failure.is_none())
                        {
                            if row.len() != fields.len() {
                                stream.failure =
                                    Some("A row did not match the query columns.".into());
                                continue;
                            }
                            let mut sizes = Vec::with_capacity(fields.len());
                            let row = row
                                .unwrap()
                                .into_iter()
                                .zip(fields.iter())
                                .map(|(value, field)| {
                                    sizes.push(results::raw_bytes(&value));
                                    values::cell(value, field)
                                })
                                .collect();
                            let encoded = retain.then(|| results::encode_typed(&row, &sizes));
                            stream.add(row, &sizes).await;
                            if let Some(encoded) = encoded {
                                budget.retain(&mut set, encoded, directory).await;
                            }
                        } else if retain {
                            budget
                                .retain(&mut set, results::encode(row, &fields), directory)
                                .await;
                        }
                        if set.limited
                            && let Some(stop) = stop.as_deref_mut()
                        {
                            stop.reached();
                        }
                    }
                    other => break other,
                }
            };
            // The exported result set ended: its last page goes out now, not
            // after the statement's later result sets.
            if matches!(end, Ok(None))
                && let Some(stream) = export_set
            {
                stream.flush().await;
            }
            // A plain read stopped at the display cap ends with error 1317. Its
            // retained rows are a complete prefix, marked limited, not incomplete.
            let stopped = matches!(&end, Err(mysql_async::Error::Server(error)) if error.code == 1317)
                && match stop.as_deref_mut() {
                    Some(stop) => stop.confirm().await,
                    None => false,
                };
            set.incomplete = end.is_err() && !stopped;
            out.limited |= set.limited;
            if keep {
                out.sets.push(set);
            }
            out.retained_bytes = initial - budget.remaining;
            end?;
        }
        if result.columns().is_none() {
            break;
        }
    }
    Ok(())
}

// MySQL does not prepare every transactional control. Only these compiled
// singleton commands take the text protocol; arbitrary source always goes
// through the server's single-statement prepare parser.
fn transaction_literal(source: &str) -> Option<&'static str> {
    let trimmed = source.trim_ascii();
    let command = trimmed.strip_suffix(';').unwrap_or(trimmed).trim_ascii();
    ["START TRANSACTION", "BEGIN", "COMMIT", "ROLLBACK"]
        .into_iter()
        .find(|k| command.eq_ignore_ascii_case(k))
}

impl MysqlEditor {
    pub fn state(&self) -> &SessionState {
        &self.state
    }
    pub fn cancel_handle(&self) -> EditorCancel {
        self.cancel.clone()
    }
    pub async fn execute(&mut self, operation: Uuid, sql: &str) -> StatementOutcome {
        self.execute_retaining(operation, sql, EDITOR_BATCH_BYTES, &std::env::temp_dir())
            .await
    }

    pub async fn execute_retaining(
        &mut self,
        operation: Uuid,
        sql: &str,
        budget: usize,
        directory: &Path,
    ) -> StatementOutcome {
        self.execute_inner(operation, sql, budget, directory, None, self.time_limit)
            .await
    }

    /// Set the statement time limit for later editor runs. `None` lets a
    /// statement run until it ends or is cancelled. Exports have no time limit.
    pub fn set_time_limit(&mut self, limit: Option<Duration>) {
        self.time_limit = limit;
    }

    /// Stream the first tabular result directly from this dispatch, before preview retention
    /// limits or omission markers. A sink failure discards further export rows
    /// while the editor drains the statement and records its database outcome.
    pub async fn execute_streaming(
        &mut self,
        operation: Uuid,
        sql: &str,
        budget: usize,
        directory: &Path,
        sink: &QueryExportSink,
    ) -> (StatementOutcome, Result<(), String>) {
        let mut stream = ExportStream {
            sink,
            started: false,
            failure: None,
            page: Vec::new(),
            bytes: 0,
            first: None,
        };
        // An export has no total deadline. The export job checks that rows
        // keep arriving and offers Cancel.
        let out = self
            .execute_inner(operation, sql, budget, directory, Some(&mut stream), None)
            .await;
        // The final page can wait for the file writer after the wire outcome is known.
        if out.error.is_none() {
            stream.flush().await;
        }
        let exported = if let Some(error) = &out.error {
            Err(error.to_string())
        } else if let Some(error) = stream.failure {
            Err(error)
        } else if !stream.started {
            Err("The statement did not return a tabular result.".into())
        } else {
            Ok(())
        };
        (out, exported)
    }

    async fn execute_inner(
        &mut self,
        operation: Uuid,
        sql: &str,
        budget: usize,
        directory: &Path,
        stream: Option<&mut ExportStream<'_>>,
        limit: Option<Duration>,
    ) -> StatementOutcome {
        let mut out = StatementOutcome::default();
        // Interrupting a statement rolls back its own changes but leaves an open
        // transaction open, so a later COMMIT would commit without them. Only a
        // plain read in autocommit mode outside a transaction is stopped.
        let mut stop = (stream.is_none()
            && self.state.autocommit
            && !self.state.in_transaction
            && datastratum_core::stoppable_read(sql))
        .then(|| CapStop {
            cancel: &self.cancel,
            operation,
            requested: None,
            stopped: false,
        });
        // mysql_async normally rewrites named parameters. Some session modes
        // have different quote rules. Refuse a rewritten statement even if the
        // server would interpret the replacement as ordinary literal text.
        let unchanged = sql.len() <= MAX_STATEMENT_BYTES
            && (!sql.contains(':')
                || mysql_common::named_params::ParsedNamedParams::parse(sql.as_bytes())
                    .is_ok_and(|parsed| parsed.query() == sql.as_bytes()));
        if !self.client.usable || !unchanged || sql.is_empty() || sql.as_bytes().contains(&0) {
            let mut slot = self.cancel.slot();
            if slot.as_ref().is_some_and(|a| a.operation == operation) {
                *slot = None;
            }
            out.error = Some(EditorError::new(EditorFailure::Rejected));
            if self.client.usable {
                out.state = Some(self.state.clone());
            }
            return out;
        }
        self.client.usable = false;
        let marker = {
            let mut slot = self.cancel.slot();
            let Some(active) = slot
                .as_ref()
                .filter(|a| a.operation == operation && !a.dispatched)
            else {
                self.client.usable = true;
                out.state = Some(self.state.clone());
                out.error = Some(EditorError::new(EditorFailure::Rejected));
                return out;
            };
            if active.veto {
                *slot = None;
                self.client.usable = true;
                out.state = Some(self.state.clone());
                out.error = Some(EditorError::new(EditorFailure::Interrupted));
                return out;
            }
            active.marker.clone()
        };
        let mut dispatched = false;
        let mut broken = false;
        let canceller = self.cancel.clone();
        let run = async {
            if let Some(command) = transaction_literal(sql) {
                self.cancel.dispatch(operation)?;
                dispatched = true;
                self.client
                    .conn
                    .query_drop(format!("{marker}{command}"))
                    .await
                    .map_err(|e| EditorError::driver(e, EditorFailure::Unknown))?;
                out.affected_rows = Some(self.client.conn.affected_rows());
                return Ok(());
            }
            // Server-side prepare guarantees that a single dispatch cannot hide a
            // second top-level statement. The native driver sends no user bindings.
            self.cancel.preparing(operation, true).await;
            let prepared = self.client.conn.prep(format!("{marker}{sql}")).await;
            // Under the control gate: a KILL QUERY is sent only while the prepare
            // still shows in the process list, before this point.
            self.cancel.preparing(operation, false).await;
            let stmt = prepared.map_err(|e| {
                broken = e.is_fatal();
                EditorError::driver(e, EditorFailure::Rejected)
            })?;
            if stmt.num_params() != 0 {
                return Err(EditorError::new(EditorFailure::Rejected));
            }
            self.cancel.dispatch(operation)?;
            dispatched = true;
            execute_prepared(
                &mut self.client.conn,
                &stmt,
                &mut out,
                Retention {
                    rows: 0,
                    remaining: budget.min(EDITOR_BATCH_BYTES),
                },
                directory,
                stream,
                stop.as_mut(),
            )
            .await
            .map_err(|e| EditorError::driver(e, EditorFailure::Unknown))
        };
        let ended = {
            tokio::pin!(run);
            match limit {
                None => Ended::Answered((&mut run).await),
                Some(limit) => match timeout(limit, &mut run).await {
                    Ok(result) => Ended::Answered(result),
                    // At the limit, stop the statement on the server as Cancel
                    // does, through the control connection, and wait for its
                    // answer. Dropped unanswered, the statement would run on
                    // until the server next wrote to the closed socket.
                    //
                    // The statement keeps being read while the KILL is prepared:
                    // one that ends at the limit keeps its own answer, and one
                    // waiting for the control gate can take it. If it ends first,
                    // the request is dropped, unless its KILL is already on the
                    // way: the server can answer the statement before it
                    // confirms the KILL, so that answer is waited for (it is
                    // bounded by IO_TIMEOUT), or the session is retired.
                    Err(_) => {
                        let request = canceller.request(operation);
                        tokio::pin!(request);
                        tokio::select! {
                            biased;
                            result = &mut run => {
                                if canceller.kill_in_flight(operation) {
                                    let _ = request.await;
                                }
                                Ended::Limited(result)
                            }
                            sent = &mut request => match sent {
                                Ok(_) => match timeout(IO_TIMEOUT, &mut run).await {
                                    Ok(result) => Ended::Limited(result),
                                    Err(_) => Ended::Lost,
                                },
                                Err(_) => Ended::Lost,
                            },
                        }
                    }
                },
            }
        };
        let result = match ended {
            Ended::Answered(result) => result,
            // A statement that ended with the KILL's interruption reached its
            // limit; one that ended first keeps its own result.
            Ended::Limited(Err(error)) if error.kind == EditorFailure::Interrupted => {
                Err(EditorError {
                    kind: EditorFailure::TimeLimit,
                    ..error
                })
            }
            Ended::Limited(result) => result,
            Ended::Lost => {
                broken = true;
                Err(EditorError::new(if dispatched {
                    EditorFailure::Unknown
                } else {
                    EditorFailure::Rejected
                }))
            }
        };
        let interrupted = matches!(
            &result,
            Err(error) if error.kind == EditorFailure::Interrupted && error.code == Some(1317)
        );
        if interrupted && let Some(mut stop) = stop {
            // The server stopped the plain read at DataStratum's request after
            // the result reached the display cap. It stays an interrupted
            // statement, so the batch stops; its retained rows stand.
            if stop.confirm().await {
                out.stopped_at_cap = true;
                out.limited = true;
            }
        } else if let Some(request) = stop.and_then(|stop| stop.requested) {
            // A stop that was still being sent when the statement ended.
            let _ = request.await;
        }
        let kill_unconfirmed = {
            let _guard = self.cancel.control_gate.lock().await;
            self.cancel
                .slot()
                .take()
                .is_some_and(|a| a.kill_unconfirmed)
        };
        out.error = result.err();
        if kill_unconfirmed {
            // A delayed KILL could otherwise land on the next statement. Preserve
            // any original terminal result, and retire this exact socket.
            if out.error.is_none() {
                out.error = Some(EditorError::new(EditorFailure::StateUnavailable));
            }
            return out;
        }
        if broken
            || out.error.as_ref().is_some_and(|e| {
                matches!(
                    e.kind,
                    EditorFailure::Unknown | EditorFailure::ResultPacketTooLarge
                )
            })
        {
            return out;
        }
        let state = timeout(
            IO_TIMEOUT,
            session_state(&mut self.client.conn, &self.state.database),
        )
        .await;
        match state {
            Ok(Ok(state)) => {
                self.client.usable = true;
                self.state = state.clone();
                out.state = Some(state);
            }
            other => {
                if out.error.is_none() {
                    out.error = Some(
                        other
                            .ok()
                            .and_then(Result::err)
                            .unwrap_or_else(|| EditorError::new(EditorFailure::StateUnavailable)),
                    );
                }
            }
        }
        out
    }
    pub async fn close(self) -> Result<(), Error> {
        {
            let _guard = self.cancel.control_gate.lock().await;
            *self.cancel.slot() = None;
        }
        self.client.close().await
    }
}

#[cfg(test)]
mod tests {
    use super::{EditorError, EditorFailure, transaction_literal};

    #[test]
    fn database_guidance_uses_known_codes_only_for_confirmed_failures() {
        let mut error = EditorError::new(EditorFailure::Database);
        let generic = error.to_string();
        for (code, hint) in [
            (1046, "Choose a database"),
            (1054, "column"),
            (1062, "unique key"),
            (1064, "syntax"),
            (1146, "selected database"),
            (1242, "single value"),
        ] {
            error.code = Some(code);
            assert!(error.to_string().contains(hint));
        }
        error.code = Some(9999);
        assert_eq!(error.to_string(), generic);
        error.kind = EditorFailure::Unknown;
        error.code = Some(1242);
        assert!(error.to_string().contains("outcome is unknown"));
    }

    #[test]
    fn text_controls_only_accept_the_complete_ascii_sql_command() {
        assert_eq!(transaction_literal(" \t cOmMiT ;\n"), Some("COMMIT"));
        for source in [
            "\u{00a0}COMMIT",
            "ROLLBACK\u{3000}",
            "COMMIT AND CHAIN",
            "COMMIT; SELECT 2",
            "COMMIT;;",
            "'COMMIT'",
        ] {
            assert_eq!(transaction_literal(source), None);
        }
    }
}
