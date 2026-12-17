use super::{Table, TableError, catalog_rows};
use crate::Session;
use datastratum_core::Value;
use sha2::{Digest, Sha256};

pub struct MovementIdentity {
    pub physical: String,
    pub revision: String,
    pub setup_revision: String,
    pub write_blocker: Option<&'static str>,
    /// Inbound foreign keys whose ON UPDATE action rewrites the referencing rows.
    pub update_references: Vec<UpdateReference>,
}

/// A foreign key in another table, or this one, with ON UPDATE CASCADE,
/// SET NULL or SET DEFAULT that references `columns` of this table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateReference {
    pub constraint: String,
    pub schema: String,
    pub table: String,
    /// CASCADE, SET NULL or SET DEFAULT.
    pub action: &'static str,
    pub columns: Vec<String>,
}

const UPDATE_REFERENCE_ROWS: usize = 1024;

/// Marks a physical identity built from the cluster's system identifier, which
/// survives restarts. Earlier identities used the postmaster start time.
pub const SYSTEM_IDENTITY: &str = "pg-system:";
/// Marks the start-time identity of a role that may not run pg_control_system().
/// Compared with a system identity, it cannot rule out the same table.
pub const START_IDENTITY: &str = "pg-start:";

impl Table {
    /// This check runs with a relation lock on the dedicated movement session.
    /// The physical identity is independent of roles and connection aliases.
    pub async fn movement_identity(
        &self,
        session: &mut Session,
    ) -> Result<MovementIdentity, TableError> {
        self.verify_locked(session).await?;
        let key = self.key.as_ref().filter(|key| key.primary);
        let key_columns = key.map(|key| key.columns.as_slice()).unwrap_or_default();
        let rows = catalog_rows(
            session,
            r#"WITH objects AS (
                  SELECT oid, pg_catalog.pg_get_constraintdef(oid) AS ddl, convalidated AS valid
                  FROM pg_catalog.pg_constraint WHERE conrelid=$1
                  UNION ALL
                  SELECT indexrelid, pg_catalog.pg_get_indexdef(indexrelid), indisvalid AND indisready
                  FROM pg_catalog.pg_index WHERE indrelid=$1
                  LIMIT 513
              )
              SELECT EXTRACT(epoch FROM pg_catalog.pg_postmaster_start_time())::pg_catalog.text,
                  pg_catalog.current_setting('server_encoding'),
                  (SELECT count(*) <= 512 FROM objects),
                  (SELECT COALESCE(string_agg(oid::pg_catalog.text || ':' || valid::pg_catalog.text || ':' ||
                    pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to(ddl,'UTF8')),'hex'), ',' ORDER BY oid, ddl),'') FROM objects),
                  EXISTS(SELECT FROM pg_catalog.pg_trigger WHERE tgrelid=$1 AND NOT tgisinternal),
                  EXISTS(SELECT FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_collation c ON c.oid=a.attcollation
                    WHERE a.attrelid=$1 AND a.attnum=ANY($2) AND NOT c.collisdeterministic)"#,
            &[&self.oid, &key_columns],
            1,
        )
        .await?;
        let Some(
            [
                Value::Text(start),
                Value::Text(encoding),
                Value::Bool(within_limit),
                Value::Text(objects),
                Value::Bool(triggers),
                Value::Bool(uncertain_key_order),
            ],
        ) = rows.first().map(Vec::as_slice)
        else {
            return Err(TableError::Catalog);
        };
        if !within_limit {
            return Err(TableError::CatalogLimit);
        }
        let update_references = update_references(session, self.oid).await?;
        let system = system_identifier(session).await?;
        // Tables without update actions keep the revision of earlier receipts.
        let references = if update_references.is_empty() {
            String::new()
        } else {
            format!("\n{update_references:?}")
        };
        // A role that cannot run pg_control_system() keeps the start-time identity.
        // It still identifies the server, but not across a restart.
        let physical = match system {
            Some(system) => format!(
                "{SYSTEM_IDENTITY}{:x}",
                Sha256::digest(format!(
                    "postgres:system:{system}:{}:{}",
                    self.database_oid, self.oid
                ))
            ),
            None => format!(
                "{START_IDENTITY}{:x}",
                Sha256::digest(format!(
                    "postgres:{start}:{}:{}",
                    self.database_oid, self.oid
                ))
            ),
        };
        let revision = format!(
            "{:x}",
            Sha256::digest(format!(
                "{physical}\n{encoding}\n{objects}\n{triggers}\n{uncertain_key_order}\n{:?}{references}",
                self.definition
            ))
        );
        let setup_revision = format!(
            "{:x}",
            Sha256::digest(format!(
                "{}:{}\n{encoding}\n{objects}\n{triggers}\n{uncertain_key_order}\n{:?}",
                self.database_oid, self.oid, self.definition
            ))
        );
        let write_blocker = if !self.mutable_relation() || key.is_none() {
            Some(
                "This PostgreSQL relation lacks the privileges or stable primary key required to verify a copy.",
            )
        } else if self.row_security || *triggers || *uncertain_key_order || encoding != "UTF8" {
            Some(
                "Row policies, triggers, key collation or server encoding prevent an exact PostgreSQL copy.",
            )
        } else {
            None
        };
        Ok(MovementIdentity {
            physical,
            revision,
            setup_revision,
            write_blocker,
            update_references,
        })
    }
}

/// The cluster's system identifier, unless the role may not read pg_control.
async fn system_identifier(session: &mut Session) -> Result<Option<String>, TableError> {
    let rows = catalog_rows(
        session,
        "SELECT pg_catalog.has_function_privilege('pg_catalog.pg_control_system()', 'EXECUTE')",
        &[],
        1,
    )
    .await?;
    match rows.first().map(Vec::as_slice) {
        Some([Value::Bool(true)]) => (),
        Some([Value::Bool(false)]) => return Ok(None),
        _ => return Err(TableError::Catalog),
    }
    let rows = catalog_rows(
        session,
        "SELECT system_identifier::pg_catalog.text FROM pg_catalog.pg_control_system()",
        &[],
        1,
    )
    .await?;
    match rows.first().map(Vec::as_slice) {
        Some([Value::Text(system)]) if !system.is_empty() => Ok(Some(system.clone())),
        _ => Err(TableError::Catalog),
    }
}

/// Foreign-key actions are internal triggers that the trigger check excludes.
/// pg_constraint is readable by every role, so the list is complete.
/// A partitioned referencing table clones its key into every partition with
/// the same referenced table; only the parent is listed. A key that
/// references a partitioned table is also cloned for each referenced
/// partition, with that partition as confrelid, so those clones are kept.
async fn update_references(
    session: &mut Session,
    oid: u32,
) -> Result<Vec<UpdateReference>, TableError> {
    let rows = catalog_rows(
        session,
        r#"SELECT c.oid::pg_catalog.text, c.conname::pg_catalog.text, n.nspname::pg_catalog.text,
                r.relname::pg_catalog.text, c.confupdtype::pg_catalog.text, a.attname::pg_catalog.text
            FROM pg_catalog.pg_constraint c
            JOIN pg_catalog.pg_class r ON r.oid=c.conrelid
            JOIN pg_catalog.pg_namespace n ON n.oid=r.relnamespace
            CROSS JOIN LATERAL pg_catalog.unnest(c.confkey) WITH ORDINALITY AS k(attnum, position)
            JOIN pg_catalog.pg_attribute a ON a.attrelid=c.confrelid AND a.attnum=k.attnum
            WHERE c.contype='f' AND c.confrelid=$1 AND c.confupdtype NOT IN ('a','r')
              AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint p
                              WHERE p.oid=c.conparentid AND p.confrelid=c.confrelid)
            ORDER BY c.oid, k.position"#,
        &[&oid],
        UPDATE_REFERENCE_ROWS,
    )
    .await?;
    let mut references: Vec<(String, UpdateReference)> = Vec::new();
    for row in rows {
        let [
            Value::Text(id),
            Value::Text(constraint),
            Value::Text(schema),
            Value::Text(table),
            Value::Text(action),
            Value::Text(column),
        ] = row.as_slice()
        else {
            return Err(TableError::Catalog);
        };
        let action = match action.as_str() {
            "c" => "CASCADE",
            "n" => "SET NULL",
            "d" => "SET DEFAULT",
            _ => return Err(TableError::Catalog),
        };
        match references.last_mut() {
            Some((last, reference)) if last == id => reference.columns.push(column.clone()),
            _ => references.push((
                id.clone(),
                UpdateReference {
                    constraint: constraint.clone(),
                    schema: schema.clone(),
                    table: table.clone(),
                    action,
                    columns: vec![column.clone()],
                },
            )),
        }
    }
    Ok(references
        .into_iter()
        .map(|(_, reference)| reference)
        .collect())
}
