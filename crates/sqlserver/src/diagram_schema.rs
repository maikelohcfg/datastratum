use crate::{Error, Kind, Limits, Session, Transaction};
use datastratum_core::{
    DiagramChange, DiagramEngine, DiagramObjectRef, DiagramSchemaOutcome, DiagramSchemaOutcomeKind,
    DiagramSchemaPlan, DiagramSchemaState, Value, compile_diagram_change,
    diagram_foreign_key_effect,
};
use tokio::sync::watch;

impl Session {
    pub async fn read_diagram_schema(
        &mut self,
        change: &DiagramChange,
    ) -> Result<DiagramSchemaState, Error> {
        if self.transaction() != Some(Transaction { depth: 0, state: 0 }) {
            return Err(Error::new(Kind::Invalid));
        }
        self.diagram_schema_state(change).await
    }

    async fn diagram_schema_state(
        &mut self,
        change: &DiagramChange,
    ) -> Result<DiagramSchemaState, Error> {
        let source = change.table();
        let objects = ordered_tables(change);
        let (diagram, native) = self.read_diagram_scope(&objects).await?;
        for row in &native {
            if row.get(6) != Some(&Value::Bool(false)) || row.get(7) != Some(&Value::Bool(false)) {
                return Err(Error::new(Kind::UnsupportedType));
            }
            let refers_to = |object: &DiagramObjectRef| {
                matches!((row.get(1), row.get(2)), (Some(Value::Text(schema)), Some(Value::Text(name)))
                    if schema == &object.schema && name == &object.name)
            };
            let is_source = refers_to(source);
            let is_reference = change.referenced_table().is_some_and(refers_to);
            if row.get(9) != Some(&Value::Bool(true))
                || is_source && row.get(8) != Some(&Value::Bool(true))
                || is_reference && row.get(10) != Some(&Value::Bool(true))
            {
                return Err(Error::new(Kind::Invalid));
            }
        }
        // Compare the full bounded, canonical observation. The host binds the
        // review to the source session. Excluding its SPID lets a fresh session
        // verify the same native object IDs, creation times and definitions.
        let origin = self.identity();
        let fingerprint = serde_json::to_string(&(
            (
                &origin.database,
                &origin.login,
                &origin.database_user,
                &origin.version,
                &origin.edition,
            ),
            native,
            &diagram.objects,
            &diagram.relationships,
        ))
        .map_err(|_| Error::new(Kind::Limit))?;
        Ok(DiagramSchemaState {
            fingerprint,
            objects: diagram.objects,
            relationships: diagram.relationships,
        })
    }

    pub async fn apply_diagram_schema(&mut self, plan: &DiagramSchemaPlan) -> DiagramSchemaOutcome {
        let observed = self.read_diagram_schema(&plan.change).await;
        let before = match observed {
            Ok(state) => state,
            Err(error) if error.kind == Kind::TargetChanged => return drifted(),
            Err(error) => return failed(error),
        };
        if !matches_review(&before, plan) {
            return drifted();
        }

        if let Err(error) = self
            .schema_statement("SET XACT_ABORT OFF; SET LOCK_TIMEOUT 5000; BEGIN TRANSACTION;")
            .await
        {
            self.client.take();
            return failed(error);
        }
        let mut wrote = false;
        let result = async {
            for table in ordered_tables(&plan.change) {
                // Lock before re-reading the source and referenced tables to keep a
                // concurrent DDL change from replacing the reviewed definition.
                let sql = format!(
                    "SELECT TOP (1) CONVERT(int,1) FROM {}.{} WITH (TABLOCKX,HOLDLOCK);",
                    quote(&table.schema),
                    quote(&table.name)
                );
                self.schema_statement(&sql).await?;
            }
            let locked = self.diagram_schema_state(&plan.change).await?;
            if !matches_review(&locked, plan) {
                return Ok(false);
            }
            wrote = true;
            for sql in &plan.sql {
                self.schema_statement(sql).await?;
                if self.transaction() != Some(Transaction { depth: 1, state: 1 }) {
                    return Err(Error::new(Kind::OutcomeUnknown));
                }
            }
            if matches!(
                &plan.change,
                DiagramChange::AddForeignKey { .. }
                    | DiagramChange::DropForeignKey { .. }
                    | DiagramChange::ReplaceForeignKey { .. }
            ) {
                let after = self.diagram_schema_state(&plan.change).await?;
                if !diagram_foreign_key_effect(DiagramEngine::Sqlserver, &plan.change, &after) {
                    return Err(Error::new(Kind::TargetChanged));
                }
            }
            Ok(true)
        }
        .await;

        match result {
            Ok(true) => {
                if self.schema_statement("COMMIT TRANSACTION;").await.is_ok()
                    && self.transaction() == Some(Transaction { depth: 0, state: 0 })
                {
                    outcome(
                        DiagramSchemaOutcomeKind::Applied,
                        "SQL Server committed the reviewed schema change.",
                    )
                } else {
                    self.client.take();
                    unknown()
                }
            }
            pending => {
                let active = self
                    .transaction()
                    .is_some_and(|transaction| transaction.depth > 0);
                let acknowledged = if active {
                    self.schema_statement("ROLLBACK TRANSACTION;").await.is_ok()
                        && self.transaction() == Some(Transaction { depth: 0, state: 0 })
                } else {
                    !wrote && self.transaction() == Some(Transaction { depth: 0, state: 0 })
                };
                if !acknowledged {
                    self.client.take();
                }
                match pending {
                    _ if wrote && !acknowledged => unknown(),
                    Err(error) if error.kind == Kind::OutcomeUnknown => {
                        self.client.take();
                        unknown()
                    }
                    Err(error) if error.kind == Kind::TargetChanged => drifted(),
                    Err(error) => failed(error),
                    Ok(_) => drifted(),
                }
            }
        }
    }

    async fn schema_statement(&mut self, sql: &str) -> Result<(), Error> {
        let (_sender, token) = watch::channel(false);
        self.execute(
            sql,
            Limits {
                rows: 2,
                bytes: 4 * 1024,
            },
            token,
        )
        .await
        .map(|_| ())
    }
}

fn matches_review(observed: &DiagramSchemaState, plan: &DiagramSchemaPlan) -> bool {
    observed.fingerprint == plan.baseline
        && compile_diagram_change(DiagramEngine::Sqlserver, &plan.change, observed)
            .is_ok_and(|sql| sql == plan.sql)
}

fn ordered_tables(change: &DiagramChange) -> Vec<&DiagramObjectRef> {
    let mut objects = change.tables();
    objects.sort_unstable();
    objects
}

fn quote(identifier: &str) -> String {
    format!("[{}]", identifier.replace(']', "]]"))
}

fn outcome(state: DiagramSchemaOutcomeKind, message: impl Into<String>) -> DiagramSchemaOutcome {
    DiagramSchemaOutcome::new(state, message)
}

fn drifted() -> DiagramSchemaOutcome {
    outcome(
        DiagramSchemaOutcomeKind::Drifted,
        "The reviewed SQL Server definition changed. Refresh the diagram and create a new review.",
    )
}

fn failed(error: Error) -> DiagramSchemaOutcome {
    outcome(
        DiagramSchemaOutcomeKind::Failed,
        format!("The schema change did not commit. {error}"),
    )
}

fn unknown() -> DiagramSchemaOutcome {
    outcome(
        DiagramSchemaOutcomeKind::OutcomeUnknown,
        "The SQL Server schema change outcome is unknown. Inspect it from a fresh connection before retrying.",
    )
}
