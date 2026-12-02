//! Run a trusted local PostgreSQL query on a dedicated read-only cursor.
use clap::Args;
use datastratum_activity::{Action, Actor, Journal};
use datastratum_application::connection::{ConnectionMode, connect_from_environment};
use datastratum_core::{Column, OperationContext, OperationState, Row};
use datastratum_postgres::{Completion, Error as PgError, Event, PageLimits, Session};
use datastratum_sql_text::{MAX_SQL_BYTES, Scope, Statement, plan, validate_dialect};
use serde_json::json;
use std::{
    error::Error,
    fmt, fs,
    future::{Future, ready},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    pin::Pin,
    time::{Duration, Instant},
};
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(30);
const ROW_BYTES: usize = 1024 * 1024;

#[derive(Args)]
pub struct Query {
    /// UTF-8 file containing one complete query with no unbound parameters.
    #[arg(long)]
    file: PathBuf,
    /// Maximum result rows, optionally reduced by the 1 MiB serialized row budget.
    #[arg(long, default_value_t=100, value_parser=clap::value_parser!(u16).range(1..=500))]
    limit: u16,
}

fn source(path: &Path) -> Result<Statement, Box<dyn Error>> {
    if !fs::metadata(path)?.is_file() {
        return Err("the SQL source must be a regular file".into());
    }
    let file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("the SQL source must be a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_SQL_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SQL_BYTES {
        return Err("the saved SQL file exceeds 512 KiB".into());
    }
    let sql = std::str::from_utf8(&bytes).map_err(|_| "the saved SQL file must be UTF-8")?;
    let mut statements = plan(sql, 0, 0, Scope::All)?;
    if statements.len() != 1 || !statements[0].parameters().is_empty() {
        return Err("choose one complete saved query without unbound parameters".into());
    }
    Ok(statements.pop().expect("one planned statement"))
}

async fn control(session: &mut Session, sql: &str) -> Result<(), PgError> {
    session
        .operation()?
        .run_with_deadline(sql, &[], PageLimits::default(), TIMEOUT, |_| ready(Ok(())))
        .await?;
    Ok(())
}

#[derive(Default)]
struct Output {
    columns: Vec<Column>,
    rows: Vec<Row>,
    bytes: usize,
    truncated_by: Option<&'static str>,
}

impl Output {
    fn collect(&mut self, event: Event) {
        match event {
            Event::Columns(columns) => self.columns = columns,
            Event::Page(page) if self.truncated_by.is_none() => {
                // Each one-row driver's page includes the surrounding JSON array brackets.
                let next_bytes =
                    self.bytes + page.encoded_bytes - 2 + usize::from(!self.rows.is_empty());
                if next_bytes > ROW_BYTES {
                    self.truncated_by = Some("bytes");
                } else {
                    self.bytes = next_bytes;
                    self.rows.extend(page.rows);
                }
            }
            Event::Page(_) => (),
        }
    }
}

#[derive(Debug)]
enum QueryError {
    Database(PgError),
    Interrupted,
}

impl From<PgError> for QueryError {
    fn from(error: PgError) -> Self {
        Self::Database(error)
    }
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(error) => error.fmt(f),
            Self::Interrupted => f.write_str("the saved query was interrupted"),
        }
    }
}

impl Error for QueryError {}

async fn cursor_step(
    session: &mut Session,
    sql: &str,
    deadline: Instant,
    interrupted: Pin<&mut impl Future<Output = io::Result<()>>>,
    mut accept: impl FnMut(Event),
) -> Result<Completion, QueryError> {
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or(PgError::Deadline)?;
    let op = session.operation()?;
    let cancel = op.cancellation();
    let query = op.run_with_deadline(
        sql,
        &[],
        PageLimits::new(1, ROW_BYTES)?,
        remaining,
        |event| {
            accept(event);
            ready(Ok(()))
        },
    );
    tokio::pin!(query);
    tokio::select! {
        result = &mut query => Ok(result?),
        Ok(()) = interrupted => {
            cancel.request().await?;
            query.await?;
            // A fetch may finish while the cancel signal is in flight. Stop the overall read.
            Err(QueryError::Interrupted)
        }
    }
}

async fn read(
    session: &mut Session,
    statement: &Statement,
    limit: u16,
) -> Result<Output, QueryError> {
    let deadline = Instant::now() + TIMEOUT;
    let mut interrupted = std::pin::pin!(tokio::signal::ctrl_c());
    control(session, "BEGIN READ ONLY").await?;
    control(session, "SET LOCAL statement_timeout TO '30s'").await?;
    // PostgreSQL's DECLARE grammar admits a single query and rejects modifying CTEs.
    // The cursor is scoped to this transaction on a fresh connection.
    let declare = format!("DECLARE ds_saved NO SCROLL CURSOR FOR {}", statement.sql());
    cursor_step(session, &declare, deadline, interrupted.as_mut(), |_| ()).await?;
    let mut output = Output {
        bytes: 2,
        ..Output::default()
    };
    while output.rows.len() < usize::from(limit) {
        let count = 16.min(usize::from(limit) - output.rows.len());
        let fetch = format!("FETCH FORWARD {count} FROM ds_saved");
        let step = cursor_step(session, &fetch, deadline, interrupted.as_mut(), |e| {
            output.collect(e)
        })
        .await?;
        if output.truncated_by.is_some() || step.returned_rows < count as u64 {
            return Ok(output);
        }
    }
    // Inspect existence without transferring a potentially large unrequested row to the CLI.
    let next = cursor_step(
        session,
        "MOVE FORWARD 1 FROM ds_saved",
        deadline,
        interrupted.as_mut(),
        |_| (),
    )
    .await?;
    output.truncated_by = match next.command_tag.as_deref() {
        Some("MOVE 1") => Some("rows"),
        Some("MOVE 0") => None,
        _ => return Err(PgError::OutcomeUnknown.into()),
    };
    Ok(output)
}

pub async fn run(
    args: Query,
    mode: ConnectionMode,
    connection: Uuid,
    mut journal: Journal,
) -> Result<(), Box<dyn Error>> {
    let statement = source(&args.file)?;
    let (mut session, _) = connect_from_environment(mode).await?;
    let (major, strings, encoding) = session.editor_dialect()?;
    validate_dialect(major, strings, &encoding)?;
    let lease = journal.register_session()?;
    let context = OperationContext {
        operation_id: Uuid::new_v4().to_string(),
        connection_id: connection.to_string(),
        connection_revision: 1,
        session_id: lease.id().to_string(),
    };
    let id = journal.begin_running(&lease, &context, Actor::Cli, Action::Sql)?;
    let result = read(&mut session, &statement, args.limit).await;
    let rolled_back = control(&mut session, "ROLLBACK").await;
    let closed = session.close().await;
    let observed = result.and_then(|value| {
        rolled_back?;
        closed?;
        Ok(value)
    });
    let state = match &observed {
        Ok(_) => OperationState::Completed,
        Err(QueryError::Interrupted) => OperationState::Cancelled,
        Err(QueryError::Database(error)) => error.operation_state(),
    };
    journal.transition(id, OperationState::Running, state, None)?;
    journal.end_session(&lease)?;
    let output = observed?;
    let response = json!({"context":context, "columns":output.columns, "rows":output.rows, "rowBytes":output.bytes,
        "truncated":output.truncated_by.is_some(), "truncatedBy":output.truncated_by});
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &response)?;
    stdout.write_all(b"\n")?;
    Ok(())
}
