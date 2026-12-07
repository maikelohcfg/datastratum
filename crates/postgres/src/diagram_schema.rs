//! Guarded PostgreSQL schema changes planned from the live database diagram.

use crate::{Error, PageLimits, Session, TransactionStatus, live_diagram, table::quote};
use datastratum_core::{
    DIAGRAM_MAX_COLUMNS, DIAGRAM_MAX_PAIRS, DiagramCatalog, DiagramCatalogError, DiagramChange,
    DiagramColumn, DiagramEngine, DiagramObjectRef, DiagramPair, DiagramRelationship,
    DiagramSchemaOutcome, DiagramSchemaOutcomeKind, DiagramSchemaPlan, DiagramSchemaState,
    compile_diagram_change,
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::timeout;
use tokio_postgres::Client;

const DEADLINE: Duration = Duration::from_secs(20);
const SETTINGS: &str = "SET LOCAL search_path TO pg_catalog, pg_temp; SET LOCAL lock_timeout TO '3s'; SET LOCAL statement_timeout TO '12s'";
const TARGET: &str = r#"
SELECT c.oid, pg_has_role(c.relowner,'USAGE'),
       encode(sha256(convert_to(row(c.relnamespace, c.relowner, c.reltype, c.relkind,
                  c.relpersistence, c.relrowsecurity, c.relforcerowsecurity, c.relacl)::text, 'UTF8')), 'hex')
FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
WHERE n.nspname::text=$1 AND c.relname::text=$2 AND c.relkind='r' AND c.relpersistence<>'t'
AND n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_(toast|temp)'
AND NOT EXISTS(SELECT FROM pg_inherits i WHERE c.oid IN (i.inhrelid,i.inhparent))
AND has_schema_privilege(n.oid,'USAGE')
AND (pg_has_role(c.relowner,'USAGE') OR has_table_privilege(c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')
     OR has_any_column_privilege(c.oid,'SELECT,INSERT,UPDATE,REFERENCES'))
"#;
const SHAPE: &str = r#"
SELECT relation, kind, ordinal, hash FROM (
    SELECT a.attrelid AS relation, 0 AS kind, a.attnum::int8 AS ordinal,
           sha256(convert_to(row(a.attname,a.atttypid,a.atttypmod,a.attcollation,a.attnotnull,
                                 a.attidentity,a.attgenerated,a.attisdropped,a.attacl,d.adbin)::text,'UTF8')) AS hash
    FROM pg_attribute a LEFT JOIN pg_attrdef d ON (a.attrelid,a.attnum)=(d.adrelid,d.adnum)
    WHERE a.attrelid=ANY($1::oid[]) AND a.attnum>0
    UNION ALL
    SELECT k.conrelid, 1, k.oid::int8, sha256(convert_to(row(k.conname,k.convalidated,k.condeferrable,
        k.condeferred,k.confrelid,pg_get_constraintdef(k.oid,false))::text,'UTF8'))
    FROM pg_constraint k WHERE k.conrelid=ANY($1::oid[])
    UNION ALL
    SELECT i.indrelid, 2, i.indexrelid::int8, sha256(convert_to(row(i.indisvalid,i.indisready,
        pg_get_indexdef(i.indexrelid))::text,'UTF8'))
    FROM pg_index i WHERE i.indrelid=ANY($1::oid[])
) a ORDER BY relation,kind,ordinal LIMIT $2
"#;
const SHAPE_LIMIT: usize = DIAGRAM_MAX_COLUMNS + DIAGRAM_MAX_PAIRS;

struct Observation {
    state: DiagramSchemaState,
    ids: BTreeMap<DiagramObjectRef, u32>,
    shapes: BTreeMap<DiagramObjectRef, String>,
}

struct Transaction<'a> {
    session: &'a mut Session,
    finished: bool,
}

impl Transaction<'_> {
    fn client(&self) -> Result<&Client, Error> {
        self.session.client.as_ref().ok_or(Error::SessionClosed)
    }

    async fn rollback(&mut self) -> Result<(), Error> {
        let client = self.client()?;
        timeout(Duration::from_secs(4), client.batch_execute("ROLLBACK"))
            .await
            .map_err(|_| Error::Deadline)?
            .map_err(native)?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.session.retire();
        }
    }
}

fn native(error: tokio_postgres::Error) -> Error {
    Error::native(error, true)
}

fn valid(table: &DiagramObjectRef) -> bool {
    [table.schema.as_str(), table.name.as_str()]
        .into_iter()
        .all(|name| !name.is_empty() && name.len() <= 63 && !name.contains('\0'))
}

fn addressed(change: &DiagramChange) -> (&DiagramObjectRef, Option<&DiagramObjectRef>) {
    match change {
        DiagramChange::RenameTable { table, .. }
        | DiagramChange::RenameColumn { table, .. }
        | DiagramChange::AddColumn { table, .. } => (table, None),
        DiagramChange::AddForeignKey { table, target, .. } => (table, Some(target)),
    }
}

fn append(hash: &mut Sha256, value: &[u8]) {
    hash.update((value.len() as u64).to_be_bytes());
    hash.update(value);
}

async fn observe(
    client: &Client,
    source: &DiagramObjectRef,
    target: Option<&DiagramObjectRef>,
    rename: Option<&str>,
) -> Result<Observation, Error> {
    let mut targets = BTreeMap::new();
    for table in std::iter::once(source).chain(target.filter(|target| *target != source)) {
        if !valid(table) {
            return Err(DiagramCatalogError::Changed.into());
        }
        let row = client
            .query_opt(TARGET, &[&table.schema, &table.name])
            .await
            .map_err(native)?
            .ok_or(DiagramCatalogError::Changed)?;
        let owned = row.try_get::<_, bool>(1).map_err(native)?;
        if table == source && !owned {
            return Err(Error::DiagramSchemaOwner);
        }
        targets.insert(
            row.try_get::<_, u32>(0).map_err(native)?,
            (table.clone(), row.try_get::<_, String>(2).map_err(native)?),
        );
    }
    if let Some(rename) = rename {
        let occupied: bool = client.query_one(
            "SELECT EXISTS(SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace \
               WHERE n.nspname::text=$1 AND c.relname::text=$2) OR EXISTS(SELECT FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace \
               WHERE n.nspname::text=$1 AND t.typname::text=$2)", &[&source.schema, &rename]
        ).await.map_err(native)?.try_get(0).map_err(native)?;
        if occupied {
            return Err(DiagramCatalogError::Changed.into());
        }
    }
    let identity = client.query_one(
        "SELECT current_database()::text, row(current_database(),(SELECT oid FROM pg_database WHERE datname=current_database()), \
         current_user,session_user,inet_server_addr(),inet_server_port(),pg_postmaster_start_time(),current_setting('server_version_num'))::text",
        &[],
    ).await.map_err(native)?;
    let database: String = identity.try_get(0).map_err(native)?;
    let instance: String = identity.try_get(1).map_err(native)?;
    let mut catalog = DiagramCatalog::new(DiagramEngine::Postgres, database);
    let mut object_hashes = BTreeMap::new();
    for (oid, (object, metadata)) in &targets {
        catalog.table(object.clone())?;
        let mut hash = Sha256::new();
        append(&mut hash, &oid.to_be_bytes());
        append(&mut hash, metadata.as_bytes());
        object_hashes.insert(*oid, hash);
    }
    let oids: Vec<_> = targets.keys().copied().collect();
    let shape = client
        .query(SHAPE, &[&oids, &(SHAPE_LIMIT as i64 + 1)])
        .await
        .map_err(native)?;
    if shape.len() > SHAPE_LIMIT {
        return Err(DiagramCatalogError::Limit.into());
    }
    for row in shape {
        let oid: u32 = row.try_get(0).map_err(native)?;
        let hash = object_hashes
            .get_mut(&oid)
            .ok_or(DiagramCatalogError::Changed)?;
        let kind: i32 = row.try_get(1).map_err(native)?;
        let ordinal: i64 = row.try_get(2).map_err(native)?;
        let value: Vec<u8> = row.try_get(3).map_err(native)?;
        append(hash, &kind.to_be_bytes());
        append(hash, &ordinal.to_be_bytes());
        append(hash, &value);
    }
    for row in client
        .query(
            live_diagram::COLUMNS,
            &[&oids, &(DIAGRAM_MAX_COLUMNS as i64 + 1)],
        )
        .await
        .map_err(native)?
    {
        let oid: u32 = row.try_get(0).map_err(native)?;
        let (table, _) = targets.get(&oid).ok_or(DiagramCatalogError::Changed)?;
        let native_type: Option<String> = row.try_get(2).map_err(native)?;
        let primary: Option<i32> = row.try_get(4).map_err(native)?;
        catalog.column(
            table,
            DiagramColumn {
                name: row.try_get(1).map_err(native)?,
                native_type: native_type.ok_or(DiagramCatalogError::Limit)?,
                nullable: Some(row.try_get(3).map_err(native)?),
                primary_key_position: primary.map(|value| value as u32),
            },
        )?;
    }
    for row in client
        .query(
            live_diagram::KEYS,
            &[&oids, &(DIAGRAM_MAX_PAIRS as i64 + 1)],
        )
        .await
        .map_err(native)?
    {
        let oid: u32 = row.try_get(0).map_err(native)?;
        let (table, _) = targets.get(&oid).ok_or(DiagramCatalogError::Changed)?;
        let schema: Option<String> = row.try_get(2).map_err(native)?;
        let name: Option<String> = row.try_get(3).map_err(native)?;
        catalog.foreign_key(
            DiagramRelationship {
                source: table.clone(),
                target: schema
                    .zip(name)
                    .map(|(schema, name)| DiagramObjectRef::new(schema, name)),
                name: row.try_get(1).map_err(native)?,
                pairs: Vec::new(),
                on_update: live_diagram::action(row.try_get(6).map_err(native)?),
                on_delete: live_diagram::action(row.try_get(7).map_err(native)?),
            },
            DiagramPair {
                source: row.try_get(4).map_err(native)?,
                target: row.try_get(5).map_err(native)?,
            },
        )?;
    }
    let graph = catalog.finish();
    let mut overall = Sha256::new();
    let mut ids = BTreeMap::new();
    let mut shapes = BTreeMap::new();
    append(&mut overall, b"datastratum-postgres-diagram-schema-v1");
    append(&mut overall, instance.as_bytes());
    for (oid, (object, _)) in targets {
        let shape = object_hashes
            .remove(&oid)
            .ok_or(DiagramCatalogError::Changed)?
            .finalize();
        append(&mut overall, object.schema.as_bytes());
        append(&mut overall, object.name.as_bytes());
        append(&mut overall, &shape);
        shapes.insert(object.clone(), format!("{shape:x}"));
        ids.insert(object, oid);
    }
    Ok(Observation {
        state: DiagramSchemaState {
            fingerprint: format!("{:x}", overall.finalize()),
            objects: graph.objects,
            relationships: graph.relationships,
        },
        ids,
        shapes,
    })
}

fn inspect_rename(change: &DiagramChange) -> Option<&str> {
    match change {
        DiagramChange::RenameTable { name, .. } => Some(name),
        _ => None,
    }
}

impl Session {
    pub async fn read_diagram_schema(
        &mut self,
        change: &DiagramChange,
    ) -> Result<DiagramSchemaState, Error> {
        if self.transaction_status() != TransactionStatus::Idle {
            return Err(Error::SessionClosed);
        }
        let mut transaction = Transaction {
            session: self,
            finished: false,
        };
        let (source, target) = addressed(change);
        let result = timeout(DEADLINE, async {
            let client = transaction.client()?;
            client
                .batch_execute(&format!(
                    "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; {SETTINGS}"
                ))
                .await
                .map_err(native)?;
            observe(client, source, target, inspect_rename(change))
                .await
                .map(|observation| observation.state)
        })
        .await
        .map_err(|_| Error::Deadline)?;
        transaction.rollback().await?;
        result
    }

    pub async fn apply_diagram_schema(&mut self, plan: &DiagramSchemaPlan) -> DiagramSchemaOutcome {
        use DiagramSchemaOutcomeKind::*;
        if self.transaction_status() != TransactionStatus::Idle {
            return DiagramSchemaOutcome::new(
                Failed,
                "The PostgreSQL schema session is unavailable.",
            );
        }
        let mut transaction = Transaction {
            session: self,
            finished: false,
        };
        let prepared = timeout(DEADLINE, prepare(&transaction, plan))
            .await
            .unwrap_or(Err(Error::Deadline));
        if !matches!(prepared, Ok(true)) {
            let rolled_back = transaction.rollback().await.is_ok();
            return match prepared {
                Ok(false)
                | Err(Error::Diagram(DiagramCatalogError::Changed) | Error::DiagramSchemaOwner)
                    if rolled_back =>
                {
                    DiagramSchemaOutcome::new(
                        Drifted,
                        "The PostgreSQL schema no longer matches this review. Refresh the diagram before reviewing again.",
                    )
                }
                Err(error) if rolled_back => DiagramSchemaOutcome::new(
                    Failed,
                    format!("PostgreSQL rolled back the schema change. {error}."),
                ),
                _ => DiagramSchemaOutcome::new(
                    Failed,
                    "The PostgreSQL transaction ended before commit.",
                ),
            };
        }
        let commit = async {
            transaction
                .session
                .operation()?
                .run("COMMIT", &[], PageLimits::default(), |_| {
                    std::future::ready(Ok(()))
                })
                .await
        };
        match timeout(Duration::from_secs(8), commit).await {
            Ok(Ok(receipt))
                if receipt.command_tag.as_deref() == Some("COMMIT")
                    && receipt.transaction == TransactionStatus::Idle =>
            {
                transaction.finished = true;
                DiagramSchemaOutcome::new(
                    Applied,
                    "PostgreSQL committed the verified schema change.",
                )
            }
            Ok(Err(error @ (Error::Database { .. } | Error::TransactionRolledBack { .. })))
                if error.operation_state() != datastratum_core::OperationState::OutcomeUnknown
                    && transaction.session.transaction_status() == TransactionStatus::Idle =>
            {
                transaction.finished = true;
                DiagramSchemaOutcome::new(
                    Failed,
                    format!("PostgreSQL rolled back the commit. {error}."),
                )
            }
            _ => DiagramSchemaOutcome::new(
                OutcomeUnknown,
                "PostgreSQL did not acknowledge the commit. Inspect the schema from a fresh session before retrying.",
            ),
        }
    }
}

async fn prepare(transaction: &Transaction<'_>, plan: &DiagramSchemaPlan) -> Result<bool, Error> {
    let client = transaction.client()?;
    let (source, target) = addressed(&plan.change);
    let rename = inspect_rename(&plan.change);
    client
        .batch_execute(&format!(
            "BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE; {SETTINGS}"
        ))
        .await
        .map_err(native)?;
    let unlocked = observe(client, source, target, rename).await?;
    if unlocked.state.fingerprint != plan.baseline {
        return Ok(false);
    }
    let lock = format!(
        "LOCK TABLE ONLY {}.{} IN ACCESS EXCLUSIVE MODE",
        quote(&source.schema),
        quote(&source.name)
    );
    client.batch_execute(&lock).await.map_err(native)?;
    let locked = observe(client, source, target, rename).await?;
    if locked.state.fingerprint != plan.baseline {
        return Ok(false);
    }
    let compiled = compile_diagram_change(DiagramEngine::Postgres, &plan.change, &locked.state)
        .map_err(|_| DiagramCatalogError::Changed)?;
    let [sql] = compiled.as_slice() else {
        return Ok(false);
    };
    if compiled != plan.sql {
        return Ok(false);
    }
    client.batch_execute(sql).await.map_err(native)?;
    // PostgreSQL's ADD FOREIGN KEY holds a native lock on the referenced table
    // during validation. Recheck its identity and definition once that lock is held.
    let renamed = rename.map(|name| DiagramObjectRef::new(&source.schema, name));
    let after = observe(client, renamed.as_ref().unwrap_or(source), target, None).await?;
    if let Some(target) = target.filter(|target| *target != source)
        && locked.shapes.get(target) != after.shapes.get(target)
    {
        return Ok(false);
    }
    if !postcondition(&plan.change, &locked, &after) {
        return Err(Error::ResultShapeChanged);
    }
    if let DiagramChange::AddForeignKey { name, .. } = &plan.change {
        let owner = after.ids.get(source).ok_or(Error::ResultShapeChanged)?;
        let verified = client
            .query_one("SELECT convalidated FROM pg_constraint WHERE conrelid=$1 AND conname::text=$2 AND contype='f'", &[owner, name])
            .await.map_err(native)?.try_get::<_, bool>(0).map_err(native)?;
        if !verified {
            return Err(Error::ResultShapeChanged);
        }
    }
    Ok(true)
}

fn postcondition(change: &DiagramChange, before: &Observation, after: &Observation) -> bool {
    use datastratum_core::{DiagramColumnType, DiagramReferentialAction};
    let source = change.table();
    let renamed = inspect_rename(change).map(|name| DiagramObjectRef::new(&source.schema, name));
    let after_source = renamed.as_ref().unwrap_or(source);
    if before.ids.get(source) != after.ids.get(after_source) {
        return false;
    }
    let Some(old) = before
        .state
        .objects
        .iter()
        .find(|object| object.schema == source.schema && object.name == source.name)
    else {
        return false;
    };
    let Some(current) =
        after.state.objects.iter().find(|object| {
            object.schema == after_source.schema && object.name == after_source.name
        })
    else {
        return false;
    };
    match change {
        DiagramChange::RenameTable { .. } => old.columns == current.columns,
        DiagramChange::RenameColumn { column, name, .. } => {
            let mut expected = old.columns.clone();
            let Some(field) = expected.iter_mut().find(|field| field.name == *column) else {
                return false;
            };
            field.name = name.clone();
            current.columns == expected
        }
        DiagramChange::AddColumn {
            column,
            native_type,
            nullable,
            ..
        } => {
            let expected = match native_type {
                DiagramColumnType::Integer => "integer".into(),
                DiagramColumnType::BigInteger => "bigint".into(),
                DiagramColumnType::Text => "text".into(),
                DiagramColumnType::Boolean => "boolean".into(),
                DiagramColumnType::Varchar { length } => format!("character varying({length})"),
                DiagramColumnType::Decimal { precision, scale } => {
                    format!("numeric({precision},{scale})")
                }
                DiagramColumnType::Date => "date".into(),
                DiagramColumnType::Timestamp => "timestamp without time zone".into(),
            };
            current
                .columns
                .strip_prefix(old.columns.as_slice())
                .is_some_and(|columns| {
                    columns
                        == [DiagramColumn {
                            name: column.clone(),
                            native_type: expected,
                            nullable: Some(*nullable),
                            primary_key_position: None,
                        }]
                })
        }
        DiagramChange::AddForeignKey {
            table,
            name,
            target,
            pairs,
            on_update,
            on_delete,
        } => {
            let action = |action| match action {
                DiagramReferentialAction::NoAction => "NO ACTION",
                DiagramReferentialAction::Restrict => "RESTRICT",
                DiagramReferentialAction::Cascade => "CASCADE",
                DiagramReferentialAction::SetNull => "SET NULL",
                DiagramReferentialAction::SetDefault => "SET DEFAULT",
            };
            current.columns == old.columns
                && after.state.relationships.iter().any(|key| {
                    key.source == *table
                        && key.name == *name
                        && key.target.as_ref() == Some(target)
                        && key.on_update.as_deref() == Some(action(*on_update))
                        && key.on_delete.as_deref() == Some(action(*on_delete))
                        && key.pairs.len() == pairs.len()
                        && key.pairs.iter().zip(pairs).all(|(actual, expected)| {
                            actual.source.as_deref() == Some(expected.source.as_str())
                                && actual.target.as_deref() == Some(expected.target.as_str())
                        })
                })
        }
    }
}
