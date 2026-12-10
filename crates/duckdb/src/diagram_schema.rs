use crate::{Error, Kind, Result, Session, SourceKind, literal, live_diagram::observe};
use datastratum_core::{
    DiagramChange, DiagramEngine, DiagramObjectRef, DiagramPage, DiagramSchemaOutcome,
    DiagramSchemaOutcomeKind as State, DiagramSchemaPlan, DiagramSchemaState,
    compile_diagram_change,
};

impl Session {
    pub fn read_diagram_schema(&self, change: &DiagramChange) -> Result<DiagramSchemaState> {
        if self.kind() != SourceKind::Database {
            return Err(Kind::Invalid.into());
        }
        self.status()?;
        let state = self.engine.read(|| self.observe_schema(change.tables()));
        self.status()?;
        state
    }

    fn observe_schema(&self, tables: Vec<&DiagramObjectRef>) -> Result<DiagramSchemaState> {
        let mut objects = Vec::new();
        let mut relationships = Vec::new();
        let mut definitions = Vec::new();
        for table in tables {
            let name = literal(&table.name);
            let schema = literal(&table.schema);
            let sql = format!("SELECT CASE WHEN strlen(sql)<=262144 THEN sql END
                FROM system.main.duckdb_tables()
                WHERE database_name=system.main.current_database() AND NOT internal AND NOT temporary
                    AND schema_name={schema} AND table_name={name} LIMIT 2");
            let (mut definitions_for_name, limited) =
                self.engine.strings(&sql, 1, 1, 256 * 1024)?;
            if limited {
                return Err(Kind::Limit.into());
            }
            let definition = definitions_for_name
                .pop()
                .ok_or(Kind::Stale)?
                .pop()
                .flatten()
                .ok_or(Kind::Limit)?;
            let model = observe(
                &self.engine,
                self.database(),
                &DiagramPage {
                    exact: Some(table.clone()),
                    ..Default::default()
                },
            )?;
            let object = model
                .objects
                .into_iter()
                .find(|object| object.schema == table.schema && object.name == table.name)
                .ok_or(Kind::Stale)?;
            definitions.push(definition);
            objects.push(object);
            relationships.extend(
                model
                    .relationships
                    .into_iter()
                    .filter(|edge| edge.source == *table),
            );
        }
        // OIDs belong to one DuckDB instance and can change in the isolated
        // writer. The pinned file and exact catalog definitions survive reopening.
        let fingerprint = serde_json::to_string(&(&definitions, &objects, &relationships))
            .map_err(|_| Kind::Invalid)?;
        Ok(DiagramSchemaState {
            fingerprint,
            objects,
            relationships,
        })
    }

    pub fn apply_diagram_schema(&self, plan: &DiagramSchemaPlan) -> DiagramSchemaOutcome {
        if !self.writable || self.kind() != SourceKind::Database {
            return DiagramSchemaOutcome::new(
                State::Failed,
                "Open this DuckDB file with read and write access to change its schema.",
            );
        }
        if let Err(error) = self
            .status()
            .and_then(|()| self.engine.execute("BEGIN TRANSACTION"))
        {
            return DiagramSchemaOutcome::new(State::Failed, error.to_string());
        }
        let prepared = self.engine.timed(|| {
            let state = self.observe_schema(plan.change.tables())?;
            if state.fingerprint != plan.baseline {
                return Err(Kind::Stale.into());
            }
            let sql = compile_diagram_change(DiagramEngine::Duckdb, &plan.change, &state)
                .map_err(|_| Kind::Invalid)?;
            if sql.len() != 1 || sql != plan.sql {
                return Err(Kind::Stale.into());
            }
            self.status()?;
            self.engine.execute(&sql[0])?;
            self.verify_schema(&plan.change)
        });
        if let Err(error) = prepared {
            if self.engine.execute("ROLLBACK").is_err() {
                return DiagramSchemaOutcome::new(
                    State::OutcomeUnknown,
                    "DuckDB could not confirm rollback. Inspect the file before retrying.",
                );
            }
            return DiagramSchemaOutcome::new(
                if error.kind == Kind::Stale {
                    State::Drifted
                } else {
                    State::Failed
                },
                message(error),
            );
        }
        match self.engine.execute("COMMIT").and_then(|()| self.status()) {
            Ok(()) => {
                DiagramSchemaOutcome::new(State::Applied, "DuckDB confirmed the schema change.")
            }
            Err(error) => DiagramSchemaOutcome::new(
                State::OutcomeUnknown,
                format!(
                    "{} DuckDB did not confirm the schema transaction. Inspect the file before retrying.",
                    message(error)
                ),
            ),
        }
    }

    fn verify_schema(&self, change: &DiagramChange) -> Result<()> {
        let mut table = change.table().clone();
        if let DiagramChange::RenameTable { name, .. } = change {
            table.name.clone_from(name);
        }
        let after = self.observe_schema(vec![&table])?;
        let columns = &after.objects[0].columns;
        let present = |name: &str| columns.iter().any(|field| field.name == name);
        let verified = match change {
            DiagramChange::RenameTable { .. } => true,
            DiagramChange::RenameColumn { column, name, .. } => present(name) && !present(column),
            DiagramChange::AddColumn {
                column, nullable, ..
            } => columns
                .iter()
                .any(|field| field.name == *column && field.nullable == Some(*nullable)),
            DiagramChange::AddForeignKey { .. }
            | DiagramChange::DropForeignKey { .. }
            | DiagramChange::ReplaceForeignKey { .. } => false,
        };
        if verified {
            Ok(())
        } else {
            Err(Kind::Stale.into())
        }
    }
}

fn message(error: Error) -> String {
    let text = error.to_string();
    match error.native_type {
        Some(kind) => format!("{text} [{kind}]"),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, Selection};
    use datastratum_core::DiagramColumnType;

    #[test]
    fn live_diagram_and_schema_changes_follow_the_pinned_database() {
        let directory = tempfile::tempdir().unwrap();
        let private = tempfile::tempdir().unwrap();
        let path = directory.path().join("diagram.duckdb");
        let engine = Engine::open_mode(Some(path.to_str().unwrap()), true).unwrap();
        engine
            .execute(
                "CREATE SCHEMA qa;
            CREATE TABLE qa.parent(b BIGINT,a BIGINT,PRIMARY KEY(a,b));
            CREATE TABLE qa.child(v BIGINT,u BIGINT,FOREIGN KEY(v,u) REFERENCES qa.parent(a,b));
            CREATE TABLE main.isolated(amount DECIMAL(16,5))",
            )
            .unwrap();
        drop(engine);

        let selection = Selection::capture(&path, private.path(), SourceKind::Database).unwrap();
        let mut reader = selection.open().unwrap();
        let diagram = reader.live_diagram(&DiagramPage::default()).unwrap();
        assert_eq!(diagram.objects.len(), 3);
        let edge = &diagram.relationships[0];
        assert_eq!(
            edge.target.as_ref(),
            Some(&DiagramObjectRef::new("qa", "parent"))
        );
        assert_eq!(
            edge.pairs
                .iter()
                .map(|pair| (pair.source.as_deref(), pair.target.as_deref()))
                .collect::<Vec<_>>(),
            [(Some("v"), Some("a")), (Some("u"), Some("b"))]
        );
        for related_to in [edge.source.clone(), edge.target.clone().unwrap()] {
            let related = reader
                .live_diagram(&DiagramPage {
                    related_to: Some(related_to),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(
                related
                    .objects
                    .iter()
                    .map(|object| object.name.as_str())
                    .collect::<Vec<_>>(),
                ["child", "parent"]
            );
            assert_eq!(related.relationships, diagram.relationships);
        }
        let lookup = reader
            .live_diagram(&DiagramPage {
                search: "ISOLATED".into(),
                names_only: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(lookup.objects[0].name, "isolated");
        assert!(lookup.objects[0].columns.is_empty());
        let table = DiagramObjectRef::new("main", "isolated");
        let change = DiagramChange::AddColumn {
            table,
            column: "note".into(),
            native_type: DiagramColumnType::Text,
            nullable: true,
        };
        let before = reader.read_diagram_schema(&change).unwrap();
        let sql = compile_diagram_change(DiagramEngine::Duckdb, &change, &before).unwrap();
        let plan = DiagramSchemaPlan {
            change: change.clone(),
            baseline: before.fingerprint,
            sql,
        };
        assert_eq!(reader.apply_diagram_schema(&plan).state, State::Failed);
        reader.close();

        #[cfg(any(target_os = "linux", windows))]
        {
            let writer = selection.open_writer().unwrap();
            let updated = writer.apply_diagram_schema(&plan);
            assert_eq!(updated.state, State::Applied, "{}", updated.message);
            assert_eq!(writer.apply_diagram_schema(&plan).state, State::Drifted);
            writer.close();
            let reader = selection.open().unwrap();
            assert!(
                reader.read_diagram_schema(&change).unwrap().objects[0]
                    .columns
                    .iter()
                    .any(|column| column.name == "note")
            );
        }
    }
}
