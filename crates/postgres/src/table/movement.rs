use super::{Table, TableError, catalog_rows};
use crate::Session;
use datastratum_core::Value;
use sha2::{Digest, Sha256};

pub struct MovementIdentity {
    pub physical: String,
    pub revision: String,
    pub setup_revision: String,
    pub write_blocker: Option<&'static str>,
}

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
        let physical = format!(
            "{:x}",
            Sha256::digest(format!(
                "postgres:{start}:{}:{}",
                self.database_oid, self.oid
            ))
        );
        let revision = format!(
            "{:x}",
            Sha256::digest(format!(
                "{physical}\n{encoding}\n{objects}\n{triggers}\n{uncertain_key_order}\n{:?}",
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
        })
    }
}
