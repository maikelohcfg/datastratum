use super::{STALE, Workbench};
use crate::{
    activity::journal,
    workbench::State,
    workspaces::{Scoped, Workspace},
};
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    DiagramChange, DiagramColumn, DiagramColumnType, DiagramEngine, DiagramObject,
    DiagramObjectRef, DiagramPage, DiagramReferentialAction, DiagramSchemaOutcome,
    DiagramSchemaOutcomeKind, DiagramSchemaPending, DiagramSchemaPlan, DiagramSchemaReview,
    DiagramSchemaState, LiveDiagramTarget, OperationState, compile_diagram_change,
    validate_diagram_change,
};
use datastratum_mysql::{Family, MysqlConnection};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

const EXPIRED: &str = "The schema review expired or changed. Review the SQL again.";
const UNKNOWN: &str = "The schema change could not be confirmed. Refresh the diagram and verify the table before retrying.";
const REVIEW_LIMIT: usize = 64;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Scope {
    Workspace(Uuid),
    SqlServer(String, Uuid),
    Saved {
        window: String,
        profile: String,
        revision: u32,
        database: String,
        engine: DiagramEngine,
    },
}

impl Scope {
    fn can_reobserve(&self, original: &LiveDiagramTarget, current: &LiveDiagramTarget) -> bool {
        original == current
            || matches!(self, Self::Saved { engine, .. } if original.engine == *engine && current.engine == *engine)
    }
}

struct Entry {
    id: Uuid,
    target: LiveDiagramTarget,
    database: String,
    plan: DiagramSchemaPlan,
    rename_columns: Option<Vec<DiagramColumn>>,
    expires: Instant,
    phase: Phase,
}

enum Phase {
    Review,
    Applying,
    Complete(DiagramSchemaOutcome),
    Reconciled {
        original: DiagramSchemaOutcome,
        observation: DiagramSchemaOutcome,
    },
}

#[derive(Default)]
pub(crate) struct Reviews(Mutex<HashMap<Scope, Entry>>);

impl Reviews {
    pub(crate) fn pending(
        &self,
        scope: &Scope,
        target: &LiveDiagramTarget,
    ) -> Result<Option<DiagramSchemaPending>, String> {
        let entries = self.0.lock().map_err(|_| EXPIRED)?;
        Ok(entries
            .get(scope)
            .filter(|entry| scope.can_reobserve(&entry.target, target))
            .and_then(|entry| match &entry.phase {
                Phase::Complete(outcome)
                    if outcome.state == DiagramSchemaOutcomeKind::OutcomeUnknown =>
                {
                    Some(DiagramSchemaPending {
                        review: DiagramSchemaReview {
                            id: entry.id.to_string(),
                            sql: entry.plan.sql.clone(),
                            database: entry.database.clone(),
                            implicit_commit: matches!(
                                target.engine,
                                DiagramEngine::Mysql | DiagramEngine::Mariadb
                            ),
                        },
                        change: entry.plan.change.clone(),
                        outcome: outcome.clone(),
                    })
                }
                _ => None,
            }))
    }

    pub(crate) fn remember(
        &self,
        scope: Scope,
        target: LiveDiagramTarget,
        database: String,
        plan: DiagramSchemaPlan,
        expected: &[DiagramObject],
    ) -> Result<DiagramSchemaReview, String> {
        let mut entries = self.0.lock().map_err(|_| EXPIRED)?;
        let now = Instant::now();
        entries.retain(|_, entry| entry.expires > now || matches!(entry.phase, Phase::Applying)
            || matches!(&entry.phase, Phase::Complete(outcome) if outcome.state == DiagramSchemaOutcomeKind::OutcomeUnknown));
        if let Some(previous) = entries.get(&scope)
            && scope.can_reobserve(&previous.target, &target)
            && (matches!(previous.phase, Phase::Applying)
                || matches!(&previous.phase,
                Phase::Complete(result) if result.state == DiagramSchemaOutcomeKind::OutcomeUnknown))
        {
            return Err("Verify the previous schema change before reviewing another one.".into());
        }
        if !entries.contains_key(&scope) && entries.len() == REVIEW_LIMIT {
            return Err("Close an unfinished schema review before preparing another.".into());
        }
        let id = Uuid::new_v4();
        let review = DiagramSchemaReview {
            id: id.to_string(),
            sql: plan.sql.clone(),
            database: database.clone(),
            implicit_commit: matches!(target.engine, DiagramEngine::Mysql | DiagramEngine::Mariadb),
        };
        let rename_columns = if let DiagramChange::RenameTable { table, .. } = &plan.change {
            expected
                .iter()
                .find(|object| object.schema == table.schema && object.name == table.name)
                .map(|object| object.columns.clone())
        } else {
            None
        };
        entries.insert(
            scope,
            Entry {
                id,
                target,
                database,
                plan,
                rename_columns,
                expires: now + Duration::from_secs(300),
                phase: Phase::Review,
            },
        );
        Ok(review)
    }

    pub(crate) async fn apply(
        &self,
        scope: Scope,
        target: LiveDiagramTarget,
        id: Uuid,
        run: impl AsyncFnOnce(DiagramSchemaPlan) -> DiagramSchemaOutcome,
    ) -> Result<DiagramSchemaOutcome, String> {
        let plan = {
            let mut entries = self.0.lock().map_err(|_| EXPIRED)?;
            let entry = entries
                .get_mut(&scope)
                .filter(|entry| entry.id == id && entry.target == target)
                .ok_or(EXPIRED)?;
            match &entry.phase {
                Phase::Complete(result) => return Ok(result.clone()),
                Phase::Reconciled { original, .. } => return Ok(original.clone()),
                Phase::Applying => {
                    return Err("This reviewed schema change is already in progress.".into());
                }
                Phase::Review if entry.expires <= Instant::now() => return Err(EXPIRED.into()),
                Phase::Review => {}
            }
            entry.phase = Phase::Applying;
            entry.plan.clone()
        };
        struct Run<'a> {
            reviews: &'a Reviews,
            scope: Scope,
            id: Uuid,
            done: bool,
        }
        impl Drop for Run<'_> {
            fn drop(&mut self) {
                if !self.done {
                    self.reviews.complete(
                        &self.scope,
                        self.id,
                        DiagramSchemaOutcome::new(
                            DiagramSchemaOutcomeKind::OutcomeUnknown,
                            UNKNOWN,
                        ),
                    );
                }
            }
        }
        let mut guard = Run {
            reviews: self,
            scope,
            id,
            done: false,
        };
        let outcome = run(plan).await;
        self.complete(&guard.scope, id, outcome.clone());
        guard.done = true;
        Ok(outcome)
    }

    fn complete(&self, scope: &Scope, id: Uuid, outcome: DiagramSchemaOutcome) {
        if let Ok(mut entries) = self.0.lock()
            && let Some(entry) = entries.get_mut(scope).filter(|entry| entry.id == id)
        {
            entry.expires = Instant::now() + Duration::from_secs(900);
            entry.phase = Phase::Complete(outcome);
        }
    }

    pub(crate) async fn verify(
        &self,
        scope: Scope,
        source: &LiveDiagramTarget,
        id: Uuid,
        observe: impl AsyncFnOnce(DiagramChange) -> Result<DiagramSchemaState, String>,
    ) -> Result<DiagramSchemaOutcome, String> {
        let (plan, rename_columns, original) = {
            let entries = self.0.lock().map_err(|_| EXPIRED)?;
            let entry = entries
                .get(&scope)
                .filter(|entry| entry.id == id && scope.can_reobserve(&entry.target, source))
                .ok_or(EXPIRED)?;
            let original = match &entry.phase {
                Phase::Complete(outcome)
                    if outcome.state == DiagramSchemaOutcomeKind::OutcomeUnknown =>
                {
                    outcome.clone()
                }
                Phase::Complete(outcome) => return Ok(outcome.clone()),
                Phase::Reconciled { observation, .. } => return Ok(observation.clone()),
                _ => return Err("The change has not returned a completed outcome.".into()),
            };
            (entry.plan.clone(), entry.rename_columns.clone(), original)
        };
        let verified = observe(plan.change.clone()).await?;
        let state = if verified.fingerprint == plan.baseline {
            DiagramSchemaOutcome::new(
                DiagramSchemaOutcomeKind::ObservedBaseline,
                "The current schema matches the reviewed baseline. The original operation’s outcome remains unconfirmed.",
            )
        } else if observed(
            source.engine,
            &plan.change,
            &verified,
            rename_columns.as_deref(),
        ) {
            DiagramSchemaOutcome::new(
                DiagramSchemaOutcomeKind::ObservedChange,
                "The current schema contains the reviewed change. The original operation’s outcome remains unconfirmed.",
            )
        } else {
            DiagramSchemaOutcome::new(
                DiagramSchemaOutcomeKind::OutcomeUnknown,
                "The database has diverged from the review. The original change could not be confirmed.",
            )
        };
        if state.state != DiagramSchemaOutcomeKind::OutcomeUnknown
            && let Ok(mut entries) = self.0.lock()
            && let Some(entry) = entries.get_mut(&scope).filter(|entry| entry.id == id)
        {
            entry.phase = Phase::Reconciled {
                original,
                observation: state.clone(),
            };
            entry.expires = Instant::now() + Duration::from_secs(900);
        }
        Ok(state)
    }
}

fn observed(
    engine: DiagramEngine,
    change: &DiagramChange,
    state: &DiagramSchemaState,
    rename_columns: Option<&[DiagramColumn]>,
) -> bool {
    let table = change.table();
    // The verifier reads the replacement only after the bound catalog has
    // confirmed that the original name is no longer visible.
    if let DiagramChange::RenameTable { name, .. } = change {
        return rename_columns.is_some_and(|columns| {
            state.objects.iter().any(|object| {
                object.schema == table.schema
                    && object.name == *name
                    && object.columns.as_slice() == columns
            })
        });
    }
    let Some(object) = state
        .objects
        .iter()
        .find(|object| object.schema == table.schema && object.name == table.name)
    else {
        return false;
    };
    let has = |name: &str| object.columns.iter().any(|column| column.name == name);
    match change {
        DiagramChange::RenameTable { .. } => false,
        DiagramChange::RenameColumn { column, name, .. } => has(name) && !has(column),
        DiagramChange::AddColumn {
            column,
            native_type,
            nullable,
            ..
        } => object.columns.iter().any(|field| {
            field.name == *column
                && field.nullable == Some(*nullable)
                && matching_type(engine, native_type, &field.native_type)
        }),
        DiagramChange::AddForeignKey {
            name,
            target,
            pairs,
            on_update,
            on_delete,
            ..
        } => state.relationships.iter().any(|edge| {
            edge.source == *table
                && edge.name == *name
                && edge.target.as_ref() == Some(target)
                && edge.pairs.len() == pairs.len()
                && edge.pairs.iter().zip(pairs).all(|(a, b)| {
                    a.source.as_ref() == Some(&b.source) && a.target.as_ref() == Some(&b.target)
                })
                && matching_action(engine, *on_update, edge.on_update.as_deref())
                && matching_action(engine, *on_delete, edge.on_delete.as_deref())
        }),
    }
}

pub(crate) fn renamed_evidence(change: DiagramChange) -> DiagramChange {
    match change {
        DiagramChange::RenameTable { table, name } => DiagramChange::RenameTable {
            table: DiagramObjectRef::new(table.schema, name),
            name: table.name,
        },
        other => other,
    }
}

fn matching_action(
    engine: DiagramEngine,
    expected: DiagramReferentialAction,
    native: Option<&str>,
) -> bool {
    use DiagramReferentialAction::*;
    match expected {
        NoAction | Restrict if matches!(engine, DiagramEngine::Mysql | DiagramEngine::Mariadb) => {
            matches!(native, Some("NO ACTION" | "RESTRICT"))
        }
        NoAction => native == Some("NO ACTION"),
        Restrict => native == Some("RESTRICT"),
        Cascade => native == Some("CASCADE"),
        SetNull => native == Some("SET NULL"),
        SetDefault => native == Some("SET DEFAULT"),
    }
}

fn matching_type(engine: DiagramEngine, expected: &DiagramColumnType, native: &str) -> bool {
    use DiagramColumnType::*;
    use DiagramEngine::*;
    let native = native.to_ascii_lowercase().replace(' ', "");
    match (engine, expected) {
        (Mysql | Mariadb, Integer) => matches!(native.as_str(), "int" | "int(11)"),
        (Sqlserver, Integer) => native == "int",
        (_, Integer) => native == "integer",
        (Mysql | Mariadb, BigInteger) => matches!(native.as_str(), "bigint" | "bigint(20)"),
        (_, BigInteger) => native == "bigint",
        (Sqlserver, Text) => native == "nvarchar(max)",
        (Duckdb, Text) => native == "varchar",
        (_, Text) => native == "text",
        (Sqlserver, Boolean) => native == "bit",
        (Mysql | Mariadb, Boolean) => native == "tinyint(1)",
        (_, Boolean) => native == "boolean",
        (Sqlserver, Varchar { length }) => native == format!("nvarchar({length})"),
        (Postgres, Varchar { length }) => native == format!("charactervarying({length})"),
        (Duckdb, Varchar { .. }) => native == "varchar",
        (_, Varchar { length }) => native == format!("varchar({length})"),
        (Postgres, Decimal { precision, scale }) => {
            native == format!("numeric({precision},{scale})")
        }
        (_, Decimal { precision, scale }) => native == format!("decimal({precision},{scale})"),
        (_, Date) => native == "date",
        (Postgres, Timestamp) => native == "timestampwithouttimezone",
        (Mysql | Mariadb, Timestamp) => native == "datetime",
        (Sqlserver, Timestamp) => native == "datetime2(7)",
        (_, Timestamp) => native == "timestamp",
    }
}

pub(crate) fn approved_plan(
    engine: DiagramEngine,
    change: DiagramChange,
    expected: &[DiagramObject],
    current: DiagramSchemaState,
    prepared_sql: Option<Vec<String>>,
) -> Result<DiagramSchemaPlan, String> {
    if expected.len() != change.tables().len()
        || expected.iter().any(|object| object.columns.len() > 2_048)
    {
        return Err("The schema draft does not describe its observed tables.".into());
    }
    for table in change.tables() {
        let valid = expected
            .iter()
            .find(|object| object.schema == table.schema && object.name == table.name)
            .zip(
                current
                    .objects
                    .iter()
                    .find(|object| object.schema == table.schema && object.name == table.name),
            )
            .is_some_and(|(before, now)| before.columns == now.columns);
        if !valid {
            return Err(
                "The table definition changed. Refresh the diagram before reviewing SQL.".into(),
            );
        }
    }
    let sql = if let Some(sql) = prepared_sql {
        validate_diagram_change(engine, &change, &current).map_err(|error| error.to_string())?;
        sql
    } else {
        compile_diagram_change(engine, &change, &current).map_err(|error| error.to_string())?
    };
    Ok(DiagramSchemaPlan {
        change,
        sql,
        baseline: current.fingerprint,
    })
}

struct MysqlWriter {
    connection: MysqlConnection,
    audit: ReadActivity,
    profiles: crate::profiles::Profiles,
    owner: (Uuid, u32),
}

struct PgWriter {
    connection: datastratum_postgres::Session,
    audit: ReadActivity,
    database: String,
}

impl PgWriter {
    async fn close(mut self) {
        let _ = tokio::join!(self.connection.close(), self.audit.close());
    }
}

struct Observation {
    database: String,
    current: DiagramSchemaState,
    prepared_sql: Option<Vec<String>>,
}

pub(crate) fn audit_state(outcome: &DiagramSchemaOutcome) -> OperationState {
    match outcome.state {
        DiagramSchemaOutcomeKind::Applied => OperationState::Completed,
        DiagramSchemaOutcomeKind::OutcomeUnknown => OperationState::OutcomeUnknown,
        _ => OperationState::Failed,
    }
}

fn failed(message: impl Into<String>) -> DiagramSchemaOutcome {
    DiagramSchemaOutcome::new(DiagramSchemaOutcomeKind::Failed, message)
}

impl MysqlWriter {
    async fn close(mut self) {
        let _ = tokio::join!(self.connection.close(), self.audit.close());
    }
}

impl Workbench {
    async fn mysql_diagram_writer(
        &self,
        state: &mut State,
        target: &LiveDiagramTarget,
    ) -> Result<MysqlWriter, String> {
        self.check_saved_source(state).await?;
        let State::Mysql(native) = state else {
            return Err(STALE.into());
        };
        if native.target.session_id != target.session_id || native.target.database.is_empty() {
            return Err(STALE.into());
        }
        let engine = match native.client.report().family {
            Some(Family::Mysql) => DiagramEngine::Mysql,
            Some(Family::Mariadb) => DiagramEngine::Mariadb,
            None => return Err(STALE.into()),
        };
        if engine != target.engine {
            return Err(STALE.into());
        }
        let owner = native.owner;
        let profiles = native.profiles.clone();
        let database = native.target.database.clone();
        let material = profiles
            .run(move |registry| registry.saved_material_for_database(owner, &database))
            .await?;
        let connection = material
            .connect_mysql()
            .await
            .map_err(|check| check.message)?;
        if connection.report() != native.client.report() {
            let _ = connection.close().await;
            return Err(STALE.into());
        }
        self.check_saved_source(state).await?;
        if !matches!(state, State::Mysql(native) if native.target.session_id == target.session_id) {
            return Err(STALE.into());
        }
        let activity = journal(profiles.directory()).await?;
        let audit = ReadActivity::open(activity, owner.0, owner.1)
            .await
            .map_err(|_| "The local activity journal is unavailable.")?;
        Ok(MysqlWriter {
            connection,
            audit,
            profiles,
            owner,
        })
    }

    async fn postgres_diagram_writer(
        &self,
        state: &mut State,
        source: &LiveDiagramTarget,
    ) -> Result<PgWriter, String> {
        self.check_saved_source(state).await?;
        let State::Connected(native) = state else {
            return Err(STALE.into());
        };
        if native.target.session_id != source.session_id || source.engine != DiagramEngine::Postgres
        {
            return Err(STALE.into());
        }
        let original = native
            .metadata
            .administration_identity()
            .await
            .map_err(|error| error.message)?;
        let target = native.target.clone();
        let activity = native.editors.activity.clone();
        let mut writer = native.editors.source.open().await?.session;
        let identity = datastratum_postgres::administration::identity(&mut writer)
            .await
            .map_err(|error| error.message)?;
        if identity != original || target.database != identity.database {
            let _ = writer.close().await;
            return Err(STALE.into());
        }
        self.check_saved_source(state).await?;
        if !matches!(state, State::Connected(native) if native.target.session_id == source.session_id)
        {
            let _ = writer.close().await;
            return Err(STALE.into());
        }
        let audit = ReadActivity::open(
            activity,
            target.connection_id.parse().map_err(|_| STALE)?,
            target.connection_revision,
        )
        .await
        .map_err(|_| "The local activity journal is unavailable.")?;
        Ok(PgWriter {
            connection: writer,
            audit,
            database: identity.database,
        })
    }

    async fn observe_diagram_schema(
        &self,
        source: &LiveDiagramTarget,
        change: &DiagramChange,
        prepare: bool,
    ) -> Result<Observation, String> {
        let mut state = self.state.lock().await;
        if source.engine == DiagramEngine::Postgres {
            let mut writer = self.postgres_diagram_writer(&mut state, source).await?;
            let database = writer.database.clone();
            let current = writer.connection.read_diagram_schema(change).await;
            writer.close().await;
            self.check_saved_source(&mut state).await?;
            if !matches!(&*state, State::Connected(native) if native.target.session_id == source.session_id)
            {
                return Err(STALE.into());
            }
            return Ok(Observation {
                database,
                current: current.map_err(|error| error.to_string())?,
                prepared_sql: None,
            });
        }
        if let (State::Sqlite(local), DiagramEngine::Sqlite) = (&mut *state, source.engine) {
            if local.receipt.session_id != source.session_id
                || local.receipt.access != datastratum_core::SqliteFileAccess::ReadWrite
            {
                return Err(STALE.into());
            }
            let file = local.file.clone();
            let database = local.receipt.name.clone();
            let change = change.clone();
            return tokio::task::spawn_blocking(move || {
                let mut file = file.lock().map_err(|_| STALE.to_owned())?;
                let current = file
                    .read_diagram_schema(&change)
                    .map_err(|error| error.to_string())?;
                let prepared_sql =
                    if prepare && matches!(change, DiagramChange::AddForeignKey { .. }) {
                        Some(
                            file.prepare_diagram_rebuild(&change, &current.fingerprint)
                                .map_err(|error| error.to_string())?,
                        )
                    } else {
                        None
                    };
                Ok(Observation {
                    database,
                    current,
                    prepared_sql,
                })
            })
            .await
            .map_err(|_| "The SQLite schema worker did not finish.")?;
        }
        if let (State::Duckdb(local), DiagramEngine::Duckdb) = (&mut *state, source.engine) {
            if local.receipt.session_id != source.session_id || !local.receipt.writable {
                return Err(STALE.into());
            }
            let database = local.receipt.database_name.clone();
            let current = local
                .read_diagram_schema(change.clone())
                .await
                .map_err(|error| error.message)?;
            return Ok(Observation {
                database,
                current,
                prepared_sql: None,
            });
        }
        let mut writer = self.mysql_diagram_writer(&mut state, source).await?;
        let database = writer.connection.report().database.clone().ok_or(STALE)?;
        let result = writer.connection.read_diagram_schema(change).await;
        writer.close().await;
        self.check_saved_source(&mut state).await?;
        if !matches!(&*state, State::Mysql(native) if native.target.session_id == source.session_id)
        {
            return Err(STALE.into());
        }
        Ok(Observation {
            database,
            current: result.map_err(|error| error.to_string())?,
            prepared_sql: None,
        })
    }

    async fn apply_diagram_schema(
        &self,
        source: &LiveDiagramTarget,
        plan: DiagramSchemaPlan,
        review: Uuid,
        workspace: &Workspace,
    ) -> DiagramSchemaOutcome {
        let mut state = self.state.lock().await;
        if source.engine == DiagramEngine::Postgres {
            let mut writer = match self.postgres_diagram_writer(&mut state, source).await {
                Ok(writer) => writer,
                Err(error) => return failed(error),
            };
            if writer.audit.begin_sql(review).await.is_err() {
                writer.close().await;
                return failed("The local activity journal could not record the schema change.");
            }
            let mut outcome = writer.connection.apply_diagram_schema(&plan).await;
            if writer.audit.finish(audit_state(&outcome)).await.is_err() {
                outcome
                    .message
                    .push_str(" The local activity journal could not record the result.");
            }
            writer.close().await;
            return outcome;
        }
        if let (State::Sqlite(local), DiagramEngine::Sqlite) = (&mut *state, source.engine) {
            if local.receipt.session_id != source.session_id
                || local.receipt.access != datastratum_core::SqliteFileAccess::ReadWrite
            {
                return failed(STALE);
            }
            let file = local.file.clone();
            return tokio::task::spawn_blocking(move || match file.lock() {
                Ok(mut pinned) => pinned.apply_diagram_schema(&plan),
                Err(_) => failed("The SQLite schema worker is unavailable."),
            })
            .await
            .unwrap_or_else(|_| {
                DiagramSchemaOutcome::new(DiagramSchemaOutcomeKind::OutcomeUnknown, UNKNOWN)
            });
        }
        if let (State::Duckdb(local), DiagramEngine::Duckdb) = (&mut *state, source.engine) {
            if local.receipt.session_id != source.session_id || !local.receipt.writable {
                return failed(STALE);
            }
            return local.apply_diagram_schema(plan).await;
        }
        let mut writer = match self.mysql_diagram_writer(&mut state, source).await {
            Ok(writer) => writer,
            Err(error) => {
                return DiagramSchemaOutcome::new(DiagramSchemaOutcomeKind::Failed, error);
            }
        };
        if writer.audit.begin_sql(review).await.is_err() {
            writer.close().await;
            return DiagramSchemaOutcome::new(
                DiagramSchemaOutcomeKind::Failed,
                "The local activity journal could not record the schema change.",
            );
        }
        let profiles = writer.profiles.clone();
        let owner = writer.owner;
        let mut outcome = writer
            .connection
            .apply_diagram_schema_guarded(&plan, async || {
                if workspace.is_closing() {
                    return false;
                }
                let current = profiles
                    .run(move |registry| registry.current_revision(owner))
                    .await;
                matches!(current, Ok(true)) && !workspace.is_closing()
            })
            .await;
        if writer.audit.finish(audit_state(&outcome)).await.is_err() {
            outcome
                .message
                .push_str(" The local activity journal could not record the result.");
        }
        writer.close().await;
        outcome
    }
}

async fn review_scope(
    workbench: &Scoped<Workbench>,
    source: &LiveDiagramTarget,
) -> Result<Scope, String> {
    let mut state = workbench.state.lock().await;
    workbench.check_saved_source(&mut state).await?;
    if workbench.workspace().is_closing() {
        return Err(STALE.into());
    }
    let target = match (&*state, source.engine) {
        (State::Connected(native), DiagramEngine::Postgres) => &native.target,
        (State::Mysql(native), DiagramEngine::Mysql | DiagramEngine::Mariadb)
            if matches!(
                (native.client.report().family, source.engine),
                (Some(Family::Mysql), DiagramEngine::Mysql)
                    | (Some(Family::Mariadb), DiagramEngine::Mariadb)
            ) =>
        {
            &native.target
        }
        (State::Sqlite(local), DiagramEngine::Sqlite)
            if local.receipt.session_id == source.session_id =>
        {
            return Ok(Scope::Workspace(workbench.key()));
        }
        (State::Duckdb(local), DiagramEngine::Duckdb)
            if local.receipt.session_id == source.session_id =>
        {
            return Ok(Scope::Workspace(workbench.key()));
        }
        _ => return Err(STALE.into()),
    };
    if target.session_id != source.session_id || target.database.is_empty() {
        return Err(STALE.into());
    }
    if target.environment_launched {
        return Ok(Scope::Workspace(workbench.key()));
    }
    Ok(Scope::Saved {
        window: workbench.workspace().owner().to_owned(),
        profile: target.connection_id.clone(),
        revision: target.connection_revision,
        database: target.database.clone(),
        engine: source.engine,
    })
}

#[tauri::command]
pub(crate) async fn live_diagram_schema_review(
    workbench: Scoped<Workbench>,
    reviews: tauri::State<'_, Reviews>,
    source: LiveDiagramTarget,
    change: DiagramChange,
    expected: Vec<DiagramObject>,
) -> Result<DiagramSchemaReview, String> {
    let scope = review_scope(&workbench, &source).await?;
    let Observation {
        database,
        current,
        prepared_sql,
    } = workbench
        .observe_diagram_schema(&source, &change, true)
        .await?;
    if review_scope(&workbench, &source).await? != scope {
        return Err(STALE.into());
    }
    let plan = approved_plan(source.engine, change, &expected, current, prepared_sql)?;
    reviews.remember(scope, source, database, plan, &expected)
}

#[tauri::command]
pub(crate) async fn live_diagram_schema_apply(
    workbench: Scoped<Workbench>,
    reviews: tauri::State<'_, Reviews>,
    source: LiveDiagramTarget,
    review_id: Uuid,
) -> Result<DiagramSchemaOutcome, String> {
    let scope = review_scope(&workbench, &source).await?;
    let target = source.clone();
    reviews
        .apply(scope, source, review_id, async |plan| {
            if workbench.workspace().is_closing() {
                return DiagramSchemaOutcome::new(DiagramSchemaOutcomeKind::Failed, STALE);
            }
            workbench
                .apply_diagram_schema(&target, plan, review_id, workbench.workspace())
                .await
        })
        .await
}

#[tauri::command]
pub(crate) async fn live_diagram_schema_verify(
    workbench: Scoped<Workbench>,
    reviews: tauri::State<'_, Reviews>,
    source: LiveDiagramTarget,
    review_id: Uuid,
) -> Result<DiagramSchemaOutcome, String> {
    let scope = review_scope(&workbench, &source).await?;
    reviews
        .verify(scope, &source, review_id, async |mut change| {
            if matches!(change, DiagramChange::RenameTable { .. }) {
                let original = workbench
                    .live_diagram(
                        source.clone(),
                        DiagramPage {
                            exact: Some(change.table().clone()),
                            ..Default::default()
                        },
                    )
                    .await?;
                if original.objects.is_empty() {
                    change = renamed_evidence(change);
                }
            }
            workbench
                .observe_diagram_schema(&source, &change, false)
                .await
                .map(|observed| observed.current)
        })
        .await
}

#[tauri::command]
pub(crate) async fn live_diagram_schema_pending(
    workbench: Scoped<Workbench>,
    reviews: tauri::State<'_, Reviews>,
    source: LiveDiagramTarget,
) -> Result<Option<DiagramSchemaPending>, String> {
    let scope = review_scope(&workbench, &source).await?;
    reviews.pending(&scope, &source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::DiagramObjectRef;

    #[tokio::test]
    async fn uncertain_review_survives_recovery_and_the_same_review_is_consumed_once() {
        let reviews = Reviews::default();
        let scope = Scope::Saved {
            window: "main".into(),
            profile: Uuid::new_v4().to_string(),
            revision: 4,
            database: "db".into(),
            engine: DiagramEngine::Mariadb,
        };
        let source = LiveDiagramTarget {
            engine: DiagramEngine::Mariadb,
            session_id: Uuid::new_v4().to_string(),
        };
        let change = DiagramChange::RenameTable {
            table: DiagramObjectRef::new("db", "items"),
            name: "new_items".into(),
        };
        let plan = DiagramSchemaPlan {
            change,
            sql: vec!["ALTER TABLE `db`.`items` RENAME TO `db`.`new_items`;".into()],
            baseline: "before".into(),
        };
        let review = reviews
            .remember(
                scope.clone(),
                source.clone(),
                "db".into(),
                plan.clone(),
                &[],
            )
            .unwrap();
        let id = review.id.parse().unwrap();
        let outcome = reviews
            .apply(scope.clone(), source.clone(), id, async |_| {
                DiagramSchemaOutcome::new(DiagramSchemaOutcomeKind::OutcomeUnknown, UNKNOWN)
            })
            .await
            .unwrap();
        assert_eq!(outcome.state, DiagramSchemaOutcomeKind::OutcomeUnknown);
        let pending = reviews.pending(&scope, &source).unwrap().unwrap();
        assert_eq!(pending.review, review);
        assert!(
            reviews
                .remember(
                    scope.clone(),
                    source.clone(),
                    "db".into(),
                    plan.clone(),
                    &[]
                )
                .is_err()
        );
        assert_eq!(
            reviews
                .apply(scope.clone(), source.clone(), id, async |_| panic!(
                    "duplicate dispatch"
                ))
                .await
                .unwrap(),
            outcome
        );
        assert!(
            reviews
                .pending(&Scope::Workspace(Uuid::new_v4()), &source)
                .unwrap()
                .is_none()
        );
        let reconnected = LiveDiagramTarget {
            session_id: Uuid::new_v4().to_string(),
            ..source.clone()
        };
        assert!(
            reviews
                .apply(scope.clone(), reconnected.clone(), id, async |_| panic!(
                    "replacement session cannot apply previous review"
                ))
                .await
                .is_err()
        );
        assert_eq!(
            reviews.pending(&scope, &reconnected).unwrap().unwrap(),
            pending
        );
        let verified = reviews
            .verify(scope.clone(), &reconnected, id, async |_| {
                Ok(DiagramSchemaState {
                    fingerprint: "before".into(),
                    objects: vec![],
                    relationships: vec![],
                })
            })
            .await
            .unwrap();
        assert_eq!(verified.state, DiagramSchemaOutcomeKind::ObservedBaseline);
        assert_eq!(
            reviews
                .apply(scope.clone(), source.clone(), id, async |_| panic!(
                    "reconciled receipt cannot dispatch"
                ))
                .await
                .unwrap(),
            outcome
        );
        assert!(reviews.pending(&scope, &source).unwrap().is_none());
        assert!(
            reviews
                .remember(scope, source, "db".into(), plan, &[])
                .is_ok()
        );
    }
}
