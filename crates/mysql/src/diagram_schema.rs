use crate::{CatalogError, CatalogFailure, Family, IO_TIMEOUT, MysqlConnection};
use datastratum_core::{
    DiagramChange, DiagramEngine, DiagramObjectRef, DiagramPage, DiagramReferentialAction,
    DiagramSchemaOutcome, DiagramSchemaOutcomeKind as State, DiagramSchemaPlan, DiagramSchemaState,
    compile_diagram_change,
};
use mysql_async::prelude::Queryable;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, time::Duration};

type Result<T> = std::result::Result<T, CatalogError>;

fn qualified(table: &DiagramObjectRef) -> Result<String> {
    let valid = |name: &str| !name.is_empty() && name.chars().count() <= 64 && !name.contains('\0');
    if !valid(&table.schema) || !valid(&table.name) {
        return Err(CatalogFailure::Invalid.into());
    }
    Ok(format!(
        "`{}`.`{}`",
        table.schema.replace('`', "``"),
        table.name.replace('`', "``")
    ))
}

fn diagnostic(error: CatalogError) -> String {
    match (error.code, error.sqlstate.as_deref()) {
        (Some(code), Some(sqlstate)) => format!("{error} [Error {code}, SQLSTATE {sqlstate}]"),
        (Some(code), None) => format!("{error} [Error {code}]"),
        _ => error.to_string(),
    }
}

impl MysqlConnection {
    pub async fn read_diagram_schema(
        &mut self,
        change: &DiagramChange,
    ) -> Result<DiagramSchemaState> {
        if !self.usable {
            return Err(CatalogFailure::Connection.into());
        }
        let observed = tokio::time::timeout(
            Duration::from_secs(20),
            self.observe_schema(change.tables()),
        )
        .await;
        match observed {
            Ok(result) => result,
            Err(_) => {
                self.usable = false;
                Err(CatalogFailure::Timeout.into())
            }
        }
    }

    async fn schema_identity(&mut self) -> Result<(String, Option<String>, String, String, u32)> {
        let identity: (String, Option<String>, String, String, u32) = self
            .conn
            .query_first(
                "SELECT CURRENT_USER(),CURRENT_ROLE(),DATABASE(),VERSION(),CONNECTION_ID()",
            )
            .await
            .map_err(CatalogError::driver)?
            .ok_or(CatalogFailure::Unavailable)?;
        if self.report.database.as_ref() != Some(&identity.2)
            || self.report.version != identity.3
            || self.conn.id() != identity.4
        {
            return Err(CatalogFailure::Gone.into());
        }
        Ok(identity)
    }

    async fn observe_schema(
        &mut self,
        tables: Vec<&DiagramObjectRef>,
    ) -> Result<DiagramSchemaState> {
        let identity = self.schema_identity().await?;
        let mut objects = Vec::new();
        let mut relationships = Vec::new();
        let mut proof = Vec::new();
        for table in tables {
            if table.schema != identity.2 {
                return Err(CatalogFailure::Invalid.into());
            }
            let name = qualified(table)?;
            let native: (String, String) = self
                .conn
                .query_first(format!("SHOW CREATE TABLE {name}"))
                .await
                .map_err(CatalogError::driver)?
                .ok_or(CatalogFailure::Gone)?;
            if native.0 != table.name || native.1.len() > 256 * 1024 {
                return Err(CatalogFailure::Limit.into());
            }
            let model = self
                .live_diagram(&DiagramPage {
                    exact: Some(table.clone()),
                    ..Default::default()
                })
                .await?;
            let object = model
                .objects
                .into_iter()
                .find(|object| object.schema == table.schema && object.name == table.name)
                .ok_or(CatalogFailure::Gone)?;
            objects.push(object);
            relationships.extend(
                model
                    .relationships
                    .into_iter()
                    .filter(|edge| edge.source == *table),
            );
            proof.push((table, native.1));
        }
        if self.schema_identity().await? != identity {
            return Err(CatalogFailure::Gone.into());
        }
        // The connection identifier is checked on each socket. Reviews can be
        // verified from a new dedicated socket with the same native authority.
        let evidence = serde_json::to_vec(&(
            &identity.0,
            &identity.1,
            &identity.2,
            &identity.3,
            &proof,
            &objects,
            &relationships,
        ))
        .map_err(|_| CatalogFailure::Unavailable)?;
        Ok(DiagramSchemaState {
            fingerprint: format!("{:x}", Sha256::digest(evidence)),
            objects,
            relationships,
        })
    }

    /// A diagram writer owns this socket. MySQL-family DDL commits implicitly.
    /// The only mutating statement is the one compiled from the reviewed change.
    pub async fn apply_diagram_schema(&mut self, plan: &DiagramSchemaPlan) -> DiagramSchemaOutcome {
        self.apply_diagram_schema_guarded(plan, async || true).await
    }

    pub async fn apply_diagram_schema_guarded(
        &mut self,
        plan: &DiagramSchemaPlan,
        before_dispatch: impl AsyncFnOnce() -> bool,
    ) -> DiagramSchemaOutcome {
        if !self.usable {
            return DiagramSchemaOutcome::new(
                State::Failed,
                "The schema writer session ended before dispatch.",
            );
        }
        let engine = match self.report.family {
            Some(Family::Mysql) => DiagramEngine::Mysql,
            Some(Family::Mariadb) => DiagramEngine::Mariadb,
            None => {
                return DiagramSchemaOutcome::new(
                    State::Failed,
                    "The database engine could not be verified.",
                );
            }
        };
        let Some(database) = self.report.database.as_deref() else {
            return DiagramSchemaOutcome::new(
                State::Failed,
                "Choose the database again before applying a change.",
            );
        };
        let mut locks = BTreeSet::new();
        for table in plan.change.tables() {
            if table.schema != database {
                return DiagramSchemaOutcome::new(
                    State::Failed,
                    "The change belongs to another database.",
                );
            }
            match qualified(table) {
                Ok(name) => {
                    locks.insert(format!("{name} WRITE"));
                }
                Err(error) => return DiagramSchemaOutcome::new(State::Failed, diagnostic(error)),
            }
        }
        let lock = format!(
            "LOCK TABLES {}",
            locks.into_iter().collect::<Vec<_>>().join(", ")
        );
        // Set a server lock deadline as well as a wire deadline. The host closes
        // this isolated socket even when a lock or DDL acknowledgement is lost.
        if let Err(error) = self
            .schema_command("SET SESSION lock_wait_timeout = 5")
            .await
        {
            return DiagramSchemaOutcome::new(State::Failed, diagnostic(error));
        }
        if let Err(error) = self.schema_command(&lock).await {
            if error.kind == CatalogFailure::Denied {
                return DiagramSchemaOutcome::new(
                    State::Failed,
                    format!(
                        "{} The guarded schema editor needs LOCK TABLES and access to the affected tables.",
                        diagnostic(error)
                    ),
                );
            }
            return DiagramSchemaOutcome::new(State::Failed, diagnostic(error));
        }
        let prepared = self.read_diagram_schema(&plan.change).await;
        let mut outcome = match prepared {
            Ok(state) if state.fingerprint == plan.baseline => {
                match compile_diagram_change(engine, &plan.change, &state) {
                    Ok(sql) if sql == plan.sql && sql.len() == 1 => {
                        if before_dispatch().await {
                            self.dispatch_schema(&sql[0]).await
                        } else {
                            DiagramSchemaOutcome::new(
                                State::Drifted,
                                "The connection profile or workspace changed before the schema change could be sent.",
                            )
                        }
                    }
                    _ => DiagramSchemaOutcome::new(
                        State::Drifted,
                        "The reviewed SQL no longer matches this table. Refresh before reviewing again.",
                    ),
                }
            }
            Ok(_) => DiagramSchemaOutcome::new(
                State::Drifted,
                "The table definition changed. Refresh the diagram and review the change again.",
            ),
            Err(error) => DiagramSchemaOutcome::new(
                if error.kind == CatalogFailure::Gone {
                    State::Drifted
                } else {
                    State::Failed
                },
                diagnostic(error),
            ),
        };
        let unlocked = self.schema_command("UNLOCK TABLES").await;
        if outcome.state == State::Applied
            && (unlocked.is_err() || !self.schema_postcondition(&plan.change).await)
        {
            outcome = DiagramSchemaOutcome::new(
                State::OutcomeUnknown,
                "The server acknowledged the SQL. Its final schema could not be verified. Refresh the diagram and inspect the table before making another change.",
            );
        }
        outcome
    }

    async fn schema_command(&mut self, sql: &str) -> Result<()> {
        if !self.usable {
            return Err(CatalogFailure::Connection.into());
        }
        let read = tokio::time::timeout(IO_TIMEOUT, self.conn.query_drop(sql)).await;
        let read = match read {
            Ok(result) => result.map_err(CatalogError::driver),
            Err(_) => Err(CatalogFailure::Timeout.into()),
        };
        if matches!(&read, Err(error) if matches!(error.kind, CatalogFailure::Timeout | CatalogFailure::Connection))
        {
            self.usable = false;
        }
        read
    }

    async fn dispatch_schema(&mut self, sql: &str) -> DiagramSchemaOutcome {
        match self.schema_command(sql).await {
            Ok(()) => DiagramSchemaOutcome::new(
                State::Applied,
                "The database confirmed the schema change.",
            ),
            Err(error)
                if matches!(
                    error.kind,
                    CatalogFailure::Timeout | CatalogFailure::Connection
                ) =>
            {
                DiagramSchemaOutcome::new(
                    State::OutcomeUnknown,
                    format!(
                        "{} The server may have applied the change. Refresh the diagram and verify before retrying.",
                        diagnostic(error)
                    ),
                )
            }
            Err(error) => DiagramSchemaOutcome::new(State::Failed, diagnostic(error)),
        }
    }

    async fn schema_postcondition(&mut self, change: &DiagramChange) -> bool {
        let mut table = change.table().clone();
        if let DiagramChange::RenameTable { name, .. } = change {
            table.name.clone_from(name);
        }
        let Ok(Ok(after)) =
            tokio::time::timeout(IO_TIMEOUT, self.observe_schema(vec![&table])).await
        else {
            return false;
        };
        let columns = &after.objects[0].columns;
        match change {
            DiagramChange::RenameTable { .. } => true,
            DiagramChange::RenameColumn { column, name, .. } => {
                columns.iter().any(|field| field.name == *name)
                    && !columns.iter().any(|field| field.name == *column)
            }
            DiagramChange::AddColumn {
                column, nullable, ..
            } => columns
                .iter()
                .any(|field| field.name == *column && field.nullable == Some(*nullable)),
            DiagramChange::AddForeignKey {
                name,
                target,
                pairs,
                on_update,
                on_delete,
                ..
            } => after.relationships.iter().any(|key| {
                key.name == *name
                    && key.target.as_ref() == Some(target)
                    && key.pairs.len() == pairs.len()
                    && key.pairs.iter().zip(pairs).all(|(native, planned)| {
                        native.source.as_ref() == Some(&planned.source)
                            && native.target.as_ref() == Some(&planned.target)
                    })
                    && same_action(key.on_update.as_deref(), *on_update)
                    && same_action(key.on_delete.as_deref(), *on_delete)
            }),
        }
    }
}

fn same_action(native: Option<&str>, planned: DiagramReferentialAction) -> bool {
    use DiagramReferentialAction::*;
    match planned {
        NoAction | Restrict => matches!(native, Some("NO ACTION" | "RESTRICT")),
        Cascade => native == Some("CASCADE"),
        SetNull => native == Some("SET NULL"),
        SetDefault => native == Some("SET DEFAULT"),
    }
}
