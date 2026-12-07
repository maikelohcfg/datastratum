//! Reviewed PostgreSQL row edits on one physical table session.
//!
//! Only the native table service supplies row identities. The application owns
//! the single-use review token, connection revision, audit journal and refresh.

use super::{RowIdentity, Table, TableColumn, TableError};
use crate::{Completion, Error, PageLimits, Session, TransactionStatus};
use bytes::BytesMut;
use datastratum_core::{OperationState, Value};
use std::collections::HashSet;
use std::fmt;
use std::future::{Future, ready};
use std::time::Duration;
use tokio::time::{Instant, timeout, timeout_at};
use tokio_postgres::types::{IsNull, ToSql, Type, to_sql_checked};

pub const MAX_CHANGES: usize = 100;
pub const MAX_FIELDS_PER_CHANGE: usize = 128;
pub const MAX_VALUE_BYTES: usize = 256 * 1024;
pub const MAX_REVIEW_BYTES: usize = 1024 * 1024;
const BATCH_DEADLINE: Duration = Duration::from_secs(60);
const ROLLBACK_DEADLINE: Duration = Duration::from_secs(3);

pub struct FieldEdit {
    pub column: String,
    /// Exact PostgreSQL text input for the target type, or SQL NULL.
    pub value: Option<String>,
}

pub enum Change {
    Insert {
        fields: Vec<FieldEdit>,
        default_values: bool,
    },
    Update {
        original: RowIdentity,
        fields: Vec<FieldEdit>,
    },
    Delete {
        original: RowIdentity,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardPoint {
    Admission,
    BeforeRow(usize),
    BeforeCommit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationErrorKind {
    Conflict,
    TargetChanged,
    PermissionDenied,
    GuardRejected,
    InvalidChange,
    InvalidIdentity,
    Unsupported,
    Limits,
    SessionState,
    Database,
    Connection,
    CommitUnknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationError {
    pub kind: MutationErrorKind,
    /// Zero-based staged change. Transaction-level errors have no index.
    pub index: Option<usize>,
    pub sqlstate: Option<String>,
    /// Count acknowledged by the offending statement, even if later rolled back.
    pub affected: Option<u64>,
}

impl MutationError {
    pub(super) fn new(kind: MutationErrorKind) -> Self {
        Self {
            kind,
            index: None,
            sqlstate: None,
            affected: None,
        }
    }

    fn at(mut self, index: usize) -> Self {
        self.index = Some(index);
        self
    }

    fn native(error: &Error) -> Self {
        let (kind, code) = match error {
            Error::Database { sqlstate, .. } => {
                let kind = match sqlstate.as_str() {
                    "42501" | "25006" => MutationErrorKind::PermissionDenied,
                    "40001" => MutationErrorKind::Conflict,
                    _ => MutationErrorKind::Database,
                };
                (kind, Some(sqlstate.clone()))
            }
            Error::ResultShapeChanged => (MutationErrorKind::TargetChanged, None),
            Error::TransactionRolledBack { .. } => (MutationErrorKind::Database, None),
            _ => (MutationErrorKind::Connection, None),
        };
        Self {
            sqlstate: code,
            ..Self::new(kind)
        }
    }

    fn table(error: TableError) -> Self {
        match error {
            TableError::Native(native) => Self::native(&native),
            _ => Self::new(MutationErrorKind::TargetChanged),
        }
    }

    pub fn is_conflict(&self) -> bool {
        self.kind == MutationErrorKind::Conflict
    }
}

impl fmt::Display for MutationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self.kind {
            MutationErrorKind::Conflict => {
                "the reviewed row no longer matches exactly one visible row"
            }
            MutationErrorKind::TargetChanged => {
                "the reviewed table, schema, role or connection changed"
            }
            MutationErrorKind::PermissionDenied => {
                "the current database role cannot apply this change"
            }
            MutationErrorKind::GuardRejected => "the operation was stopped before commit",
            MutationErrorKind::InvalidChange => "the staged edit is invalid",
            MutationErrorKind::InvalidIdentity => {
                "the original row identity is invalid for this table"
            }
            MutationErrorKind::Unsupported => {
                "this relation or PostgreSQL type does not support staged editing"
            }
            MutationErrorKind::Limits => "the staged changes exceed the batch limits",
            MutationErrorKind::SessionState => "an idle, live table session is required",
            MutationErrorKind::Database => "PostgreSQL rejected the staged change",
            MutationErrorKind::Connection => {
                "the database connection or operation deadline interrupted the batch"
            }
            MutationErrorKind::CommitUnknown => "the commit outcome needs independent verification",
        };
        f.write_str(message)?;
        if let Some(code) = &self.sqlstate {
            write!(f, " (SQLSTATE {code})")?;
        }
        Ok(())
    }
}

impl std::error::Error for MutationError {}

pub struct ReviewedParameter {
    label: String,
    native_type: String,
    value: Option<String>,
}

impl ReviewedParameter {
    pub fn label(&self) -> &str {
        &self.label
    }
    pub fn native_type(&self) -> &str {
        &self.native_type
    }
    /// Available to the explicit review renderer. Debug and native driver logs redact this.
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }
}

impl fmt::Debug for ReviewedParameter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReviewedParameter([redacted])")
    }
}

impl ToSql for ReviewedParameter {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        self.value.to_sql(ty, out)
    }
    fn accepts(ty: &Type) -> bool {
        *ty == Type::TEXT
    }
    to_sql_checked!();
}

pub struct ReviewedStatement {
    sql: String,
    parameters: Vec<ReviewedParameter>,
}

impl ReviewedStatement {
    pub fn sql(&self) -> &str {
        &self.sql
    }
    pub fn parameters(&self) -> &[ReviewedParameter] {
        &self.parameters
    }

    fn bind(
        &mut self,
        label: String,
        native_type: &str,
        value: Option<String>,
        budget: &mut usize,
    ) -> Result<usize, MutationError> {
        let len = value.as_deref().map_or(0, str::len);
        if len > MAX_VALUE_BYTES {
            return Err(MutationError::new(MutationErrorKind::Limits));
        }
        if value.as_ref().is_some_and(|v| v.contains('\0')) {
            return Err(MutationError::new(MutationErrorKind::InvalidChange));
        }
        charge(budget, label.len() + native_type.len() + len)?;
        self.parameters.push(ReviewedParameter {
            label,
            native_type: native_type.into(),
            value,
        });
        Ok(self.parameters.len())
    }
}

/// The review exposes no mutable templates or parameters. Consumed on apply.
pub struct PreparedChanges {
    table: Table,
    statements: Vec<ReviewedStatement>,
}

impl PreparedChanges {
    pub fn statements(&self) -> &[ReviewedStatement] {
        &self.statements
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    Rejected(MutationError),
    RolledBack(MutationError),
    /// No COMMIT sent. The session was retired without a rollback acknowledgement.
    Aborted(MutationError),
    Committed {
        affected: Vec<u64>,
    },
    /// COMMIT may have reached the server. The session was retired.
    CommitUnknown(MutationError),
}

fn charge(budget: &mut usize, bytes: usize) -> Result<(), MutationError> {
    *budget = budget
        .checked_sub(bytes)
        .ok_or_else(|| MutationError::new(MutationErrorKind::Limits))?;
    Ok(())
}

/// Use PostgreSQL's stable builtin type OIDs and catalog-identified enum types
/// for native text input.
pub fn editable_type(column: &TableColumn) -> bool {
    column.is_enum
        || column.type_schema == "pg_catalog"
            && matches!(
                Type::from_oid(column.type_oid),
                Some(
                    Type::BOOL
                        | Type::BYTEA
                        | Type::INT8
                        | Type::INT2
                        | Type::INT4
                        | Type::TEXT
                        | Type::OID
                        | Type::JSON
                        | Type::FLOAT4
                        | Type::FLOAT8
                        | Type::BPCHAR
                        | Type::VARCHAR
                        | Type::DATE
                        | Type::TIME
                        | Type::TIMESTAMP
                        | Type::TIMESTAMPTZ
                        | Type::INTERVAL
                        | Type::TIMETZ
                        | Type::NUMERIC
                        | Type::UUID
                        | Type::JSONB
                )
            )
}

pub fn prepare(
    session: &Session,
    table: &Table,
    changes: Vec<Change>,
) -> Result<PreparedChanges, MutationError> {
    if !table.belongs_to(session) {
        return Err(MutationError::new(MutationErrorKind::TargetChanged));
    }
    if session.transaction_status() != TransactionStatus::Idle {
        return Err(MutationError::new(MutationErrorKind::SessionState));
    }
    if !table.mutable_relation() {
        return Err(MutationError::new(MutationErrorKind::Unsupported));
    }
    if changes.is_empty() || changes.len() > MAX_CHANGES {
        return Err(MutationError::new(MutationErrorKind::Limits));
    }
    let mut seen_rows = HashSet::new();
    for (i, change) in changes.iter().enumerate() {
        if let Change::Update { original, .. } | Change::Delete { original } = change
            && (!table.owns_identity(original) || !seen_rows.insert(original.key.as_slice()))
        {
            return Err(MutationError::new(MutationErrorKind::InvalidIdentity).at(i));
        }
    }
    let mut budget = MAX_REVIEW_BYTES;
    let statements = changes
        .into_iter()
        .enumerate()
        .map(|(i, change)| review(table, change, &mut budget).map_err(|e| e.at(i)))
        .collect::<Result<_, _>>()?;
    Ok(PreparedChanges {
        table: table.clone(),
        statements,
    })
}

fn review(
    table: &Table,
    change: Change,
    budget: &mut usize,
) -> Result<ReviewedStatement, MutationError> {
    let mut statement = ReviewedStatement {
        sql: String::new(),
        parameters: Vec::new(),
    };
    let target = format!("{} AS ds_row", table.qualified_name());
    statement.sql = match change {
        Change::Insert {
            fields,
            default_values: true,
        } => {
            if !fields.is_empty()
                || table
                    .columns
                    .iter()
                    .any(|c| !c.nullable && !c.has_default && !c.generated && !c.identity)
            {
                return Err(MutationError::new(MutationErrorKind::InvalidChange));
            }
            if !table.privileges.insert {
                return Err(MutationError::new(MutationErrorKind::PermissionDenied));
            }
            format!("INSERT INTO {target} DEFAULT VALUES")
        }
        Change::Insert {
            fields,
            default_values: false,
        } => {
            let edits = checked_fields(&mut statement, table, fields, true, budget)?;
            let (names, binds): (Vec<_>, Vec<_>) = edits.into_iter().unzip();
            format!(
                "INSERT INTO {target} ({}) VALUES ({})",
                names.join(", "),
                binds.join(", ")
            )
        }
        Change::Update { original, fields } => {
            let edits = checked_fields(&mut statement, table, fields, false, budget)?;
            let assignments = edits
                .into_iter()
                .map(|(name, bind)| format!("{name} = {bind}"))
                .collect::<Vec<_>>();
            let predicate = identity_predicate(&mut statement, table, original, budget)?;
            format!(
                "UPDATE ONLY {target} SET {} WHERE {predicate}",
                assignments.join(", ")
            )
        }
        Change::Delete { original } => {
            if !table.privileges.delete {
                return Err(MutationError::new(MutationErrorKind::PermissionDenied));
            }
            let predicate = identity_predicate(&mut statement, table, original, budget)?;
            format!("DELETE FROM ONLY {target} WHERE {predicate}")
        }
    };
    // PostgreSQL fixes the result types of a prepared statement. The nullable
    // whole-row expression binds that contract to the actual target's unique
    // composite type, without returning any stored column values.
    statement
        .sql
        .push_str(" RETURNING ds_row.tableoid, CASE WHEN false THEN ds_row.* END");
    charge(budget, statement.sql.len())?;
    Ok(statement)
}

fn checked_fields(
    statement: &mut ReviewedStatement,
    table: &Table,
    fields: Vec<FieldEdit>,
    insert: bool,
    budget: &mut usize,
) -> Result<Vec<(String, String)>, MutationError> {
    if fields.is_empty() {
        return Err(MutationError::new(MutationErrorKind::InvalidChange));
    }
    if fields.len() > MAX_FIELDS_PER_CHANGE {
        return Err(MutationError::new(MutationErrorKind::Limits));
    }
    let mut seen = HashSet::new();
    let mut edits = Vec::with_capacity(fields.len());
    for field in fields {
        let column = table
            .columns
            .iter()
            .find(|c| c.name == field.column)
            .ok_or_else(|| MutationError::new(MutationErrorKind::InvalidChange))?;
        if !seen.insert(column.attnum) || column.generated || column.identity_always {
            return Err(MutationError::new(MutationErrorKind::InvalidChange));
        }
        if !(if insert {
            column.insertable
        } else {
            column.updatable
        }) {
            return Err(MutationError::new(MutationErrorKind::PermissionDenied));
        }
        if !editable_type(column) {
            return Err(MutationError::new(MutationErrorKind::Unsupported));
        }
        let index = statement.bind(
            column.name.clone(),
            &column.native_type,
            field.value,
            budget,
        )?;
        edits.push((column.quoted_name(), column.bind_text(index)));
    }
    Ok(edits)
}

fn identity_predicate(
    statement: &mut ReviewedStatement,
    table: &Table,
    original: RowIdentity,
    budget: &mut usize,
) -> Result<String, MutationError> {
    let invalid = || MutationError::new(MutationErrorKind::InvalidIdentity);
    let key = table.key.as_ref().ok_or_else(invalid)?;
    if original.relation_oid != table.oid
        || original.table_oid != table.oid
        || original.key.len() != key.columns.len()
        || key.columns.is_empty()
        || original.xmin.parse::<u32>().is_err()
        || original.next_xmin_cycle.parse::<u64>().is_err()
    {
        return Err(invalid());
    }
    let mut matches = Vec::new();
    for (attnum, value) in key.columns.iter().zip(&original.key) {
        let column = table.column(*attnum).ok_or_else(invalid)?;
        if !column.selectable || !column.comparable() {
            return Err(invalid());
        }
        let index = statement.bind(
            format!("original {}", column.name),
            &column.native_type,
            Some(value.clone()),
            budget,
        )?;
        matches.push(format!(
            "{} OPERATOR(pg_catalog.=) {}",
            column.quoted_name(),
            column.bind_text(index)
        ));
    }
    let tableoid = statement.bind(
        "original tableoid".into(),
        "oid",
        Some(original.table_oid.to_string()),
        budget,
    )?;
    let xmin = statement.bind(
        "original xmin".into(),
        "xid",
        Some(original.xmin.clone()),
        budget,
    )?;
    matches.push(format!(
        "tableoid OPERATOR(pg_catalog.=) ${tableoid}::pg_catalog.text::pg_catalog.oid"
    ));
    matches.push(format!(
        "xmin OPERATOR(pg_catalog.=) ${xmin}::pg_catalog.text::pg_catalog.xid"
    ));
    // A PostgreSQL xmin is 32 bits. Keep at least half a full XID cycle
    // between the live snapshot and the next possible reuse of this raw xid.
    let cycle = statement.bind(
        "original xmin reuse boundary".into(),
        "numeric",
        Some(original.next_xmin_cycle.clone()),
        budget,
    )?;
    matches.push(format!(
        "(pg_catalog.pg_snapshot_xmax(pg_catalog.pg_current_snapshot())::pg_catalog.text::pg_catalog.numeric \
         OPERATOR(pg_catalog.+) 2147483648::pg_catalog.numeric) OPERATOR(pg_catalog.<) \
         ${cycle}::pg_catalog.text::pg_catalog.numeric"));
    Ok(matches.join(" AND "))
}

async fn execute(
    session: &mut Session,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Completion, Error> {
    session
        .operation()?
        .run(sql, params, PageLimits::default(), |_| ready(Ok(())))
        .await
}

async fn execute_row(
    session: &mut Session,
    statement: &ReviewedStatement,
    table: &Table,
) -> Result<u64, MutationError> {
    let params: Vec<_> = statement
        .parameters
        .iter()
        .map(|p| p as &(dyn ToSql + Sync))
        .collect();
    let oid = table.oid.to_string();
    let mut correct_table = true;
    let completion = session
        .operation()
        .map_err(|e| MutationError::native(&e))?
        .expect_relation(table.oid, 1, table.row_type_oid)
        .run(statement.sql(), &params, PageLimits::default(), |event| {
            if let crate::Event::Page(page) = event {
                correct_table &= page.rows.iter().all(|r| {
                    matches!(r.as_slice(),
                    [Value::UInt64(actual), Value::Null] if *actual==oid)
                });
            }
            ready(Ok(()))
        })
        .await
        .map_err(|e| MutationError::native(&e))?;
    if !correct_table {
        return Err(MutationError::new(MutationErrorKind::TargetChanged));
    }
    if completion.affected_rows != Some(1)
        || completion.returned_rows != 1
        || completion.transaction != TransactionStatus::Active
    {
        return Err(MutationError {
            affected: completion.affected_rows,
            ..MutationError::new(MutationErrorKind::Conflict)
        });
    }
    Ok(completion.returned_rows)
}

/// An interrupted task never returns a physical session with an open write
/// transaction to its caller. Before commit, disconnection aborts that transaction.
pub(super) struct ActiveBatch<'a> {
    pub(super) session: &'a mut Session,
    pub(super) settled: bool,
}

impl Drop for ActiveBatch<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.session.retire();
        }
    }
}

impl ActiveBatch<'_> {
    pub(super) async fn rollback(mut self, problem: MutationError) -> ApplyOutcome {
        if matches!(timeout(ROLLBACK_DEADLINE, execute(self.session, "ROLLBACK", &[])).await,
            Ok(Ok(c)) if c.command_tag.as_deref() == Some("ROLLBACK") && c.transaction == TransactionStatus::Idle)
        {
            self.settled = true;
            ApplyOutcome::RolledBack(problem)
        } else {
            ApplyOutcome::Aborted(problem)
        }
    }

    pub(super) async fn commit(mut self, affected: Vec<u64>, deadline: Instant) -> ApplyOutcome {
        let problem = match timeout_at(deadline, execute(self.session, "COMMIT", &[])).await {
            Ok(Ok(c))
                if c.command_tag.as_deref() == Some("COMMIT")
                    && c.transaction == TransactionStatus::Idle =>
            {
                self.settled = true;
                return ApplyOutcome::Committed { affected };
            }
            Ok(Err(error)) => {
                let problem = MutationError::native(&error);
                if error.operation_state() != OperationState::OutcomeUnknown {
                    if self.session.transaction_status() == TransactionStatus::Idle
                        && matches!(
                            error,
                            Error::Database { .. } | Error::TransactionRolledBack { .. }
                        )
                    {
                        self.settled = true;
                        return ApplyOutcome::RolledBack(problem);
                    }
                    if matches!(
                        self.session.transaction_status(),
                        TransactionStatus::Active | TransactionStatus::Failed
                    ) {
                        return self.rollback(problem).await;
                    }
                }
                problem
            }
            _ => MutationError::new(MutationErrorKind::CommitUnknown),
        };
        ApplyOutcome::CommitUnknown(MutationError {
            kind: MutationErrorKind::CommitUnknown,
            ..problem
        })
    }
}

pub async fn apply<F, Fut>(
    session: &mut Session,
    prepared: PreparedChanges,
    mut guard: F,
) -> ApplyOutcome
where
    F: FnMut(GuardPoint) -> Fut,
    Fut: Future<Output = bool>,
{
    if !prepared.table.belongs_to(session) {
        return ApplyOutcome::Rejected(MutationError::new(MutationErrorKind::TargetChanged));
    }
    if session.transaction_status() != TransactionStatus::Idle {
        return ApplyOutcome::Rejected(MutationError::new(MutationErrorKind::SessionState));
    }
    let deadline = Instant::now() + BATCH_DEADLINE;
    if let Err(reason) = check_guard(&mut guard, GuardPoint::Admission, deadline).await {
        return ApplyOutcome::Rejected(reason);
    }
    let mut batch = ActiveBatch {
        session,
        settled: false,
    };
    match timeout_at(
        deadline,
        execute(batch.session, "BEGIN ISOLATION LEVEL READ COMMITTED", &[]),
    )
    .await
    {
        Ok(Ok(c))
            if c.command_tag.as_deref() == Some("BEGIN")
                && c.transaction == TransactionStatus::Active => {}
        Ok(Err(error)) if batch.session.transaction_status() == TransactionStatus::Idle => {
            batch.settled = true;
            return ApplyOutcome::Rejected(MutationError::native(&error));
        }
        _ => return ApplyOutcome::Aborted(MutationError::new(MutationErrorKind::Connection)),
    }
    let result = timeout_at(
        deadline,
        run_rows(batch.session, &prepared, &mut guard, deadline),
    )
    .await;
    match result {
        Ok(Ok(counts)) => batch.commit(counts, deadline).await,
        Ok(Err(problem)) => batch.rollback(problem).await,
        Err(_) => {
            batch
                .rollback(MutationError::new(MutationErrorKind::Connection))
                .await
        }
    }
}

async fn check_guard<F, Fut>(
    guard: &mut F,
    point: GuardPoint,
    deadline: Instant,
) -> Result<(), MutationError>
where
    F: FnMut(GuardPoint) -> Fut,
    Fut: Future<Output = bool>,
{
    match timeout_at(deadline, guard(point)).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(MutationError::new(MutationErrorKind::GuardRejected)),
        Err(_) => Err(MutationError::new(MutationErrorKind::Connection)),
    }
}

async fn run_rows<F, Fut>(
    session: &mut Session,
    prepared: &PreparedChanges,
    guard: &mut F,
    deadline: Instant,
) -> Result<Vec<u64>, MutationError>
where
    F: FnMut(GuardPoint) -> Fut,
    Fut: Future<Output = bool>,
{
    prepared
        .table
        .verify_locked(session)
        .await
        .map_err(MutationError::table)?;
    for setting in [
        "SET LOCAL DateStyle = 'ISO, YMD'",
        "SET LOCAL TimeZone = 'UTC'",
    ] {
        execute(session, setting, &[])
            .await
            .map_err(|e| MutationError::native(&e))?;
    }
    let mut counts = Vec::with_capacity(prepared.statements.len());
    for (i, statement) in prepared.statements.iter().enumerate() {
        check_guard(guard, GuardPoint::BeforeRow(i), deadline)
            .await
            .map_err(|e| e.at(i))?;
        counts.push(
            execute_row(session, statement, &prepared.table)
                .await
                .map_err(|e| e.at(i))?,
        );
    }
    // ACL and index changes can commit while row writers hold their normal
    // table lock. Re-read the catalog before taking the final caller barrier.
    prepared
        .table
        .verify_locked(session)
        .await
        .map_err(MutationError::table)?;
    check_guard(guard, GuardPoint::BeforeCommit, deadline).await?;
    Ok(counts)
}
