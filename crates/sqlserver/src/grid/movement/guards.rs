//! Catalog facts that decide whether a transfer may read or write a table:
//! inbound foreign keys with update actions, triggers and row-level security.
//!
//! SQL Server shows catalog rows only for objects the login has a permission
//! on. Each fact therefore carries whether the login can see all of it, and
//! callers treat an unprovable answer as the unsafe one. One fact relies on
//! another for that: `unlisted_reference_columns` is complete only together
//! with `triggers_visible` (or for sysadmin and dbo), because a login without
//! VIEW DEFINITION on the table may not see its indexes either.

use super::{GridTable, text};
use crate::{Error, Kind, Session};
use datastratum_core::{Row, Value};

const REFERENCE_ROWS: usize = 1024;
const UNIQUE_COLUMNS: usize = 4096;

/// A foreign key on another table whose ON UPDATE action rewrites that table
/// when one of `columns` changes in the inspected table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovementUpdateReference {
    pub constraint: String,
    pub schema: String,
    pub table: String,
    /// `CASCADE`, `SET NULL` or `SET DEFAULT`.
    pub action: String,
    /// Referenced columns of the inspected table, in foreign-key order.
    pub columns: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MovementGuards {
    pub update_references: Vec<MovementUpdateReference>,
    /// Unique-key columns that a foreign key the login cannot see could
    /// reference. Empty for sysadmin and dbo, who see every foreign key.
    ///
    /// Complete only when `triggers_visible` holds or the login is sysadmin
    /// or dbo. Without VIEW DEFINITION on the table, a DENY (such as one on
    /// its schema) can hide the table's indexes too, and the list is then
    /// empty or partial. Callers must not write to such a table; the
    /// desktop's `write_blocker` refuses it through `triggers_visible`.
    pub unlisted_reference_columns: Vec<String>,
    /// The table has at least one DML trigger, enabled or not.
    pub triggers: bool,
    /// The login has VIEW DEFINITION on the table, so `triggers` is complete.
    pub triggers_visible: bool,
    /// An enabled security policy with a FILTER predicate on the table.
    pub row_filter: Option<String>,
    /// The login can see every security policy in the database.
    pub policies_visible: bool,
}

impl MovementGuards {
    /// Guards that add nothing to a table's revision, so receipts written
    /// before these checks existed still match ordinary tables.
    pub fn is_plain(&self) -> bool {
        self.update_references.is_empty()
            && self.unlisted_reference_columns.is_empty()
            && !self.triggers
            && self.triggers_visible
            && self.row_filter.is_none()
            && self.policies_visible
    }
}

// Catalog views and functions documented for SQL Server 2017 and later and
// Azure SQL Database.
pub(super) fn references_statement(id: i32) -> String {
    format!(
        "SELECT fk.name, s.name, t.name, fk.update_referential_action_desc, c.name
         FROM sys.foreign_keys fk
         JOIN sys.foreign_key_columns k ON k.constraint_object_id=fk.object_id
         JOIN sys.tables t ON t.object_id=fk.parent_object_id
         JOIN sys.schemas s ON s.schema_id=t.schema_id
         JOIN sys.columns c ON c.object_id=k.referenced_object_id AND c.column_id=k.referenced_column_id
         WHERE fk.referenced_object_id={id} AND fk.update_referential_action<>0
         ORDER BY fk.object_id, k.constraint_column_id"
    )
}

pub(super) fn facts_statement(id: i32, address: &str) -> String {
    format!(
        "SELECT CONVERT(int,CASE WHEN IS_SRVROLEMEMBER('sysadmin')=1 OR USER_NAME()=N'dbo' THEN 1 ELSE 0 END),
                CONVERT(int,HAS_PERMS_BY_NAME(N'{}','OBJECT','VIEW DEFINITION')),
                CONVERT(bit,CASE WHEN EXISTS(SELECT 1 FROM sys.triggers WHERE parent_id={id}) THEN 1 ELSE 0 END),
                (SELECT TOP (1) CONVERT(nvarchar(260),QUOTENAME(OBJECT_SCHEMA_NAME(p.object_id))+N'.'+QUOTENAME(p.name))
                   FROM sys.security_policies p
                   JOIN sys.security_predicates sp ON sp.object_id=p.object_id
                  WHERE sp.target_object_id={id} AND sp.predicate_type=0 AND p.is_enabled=1
                  ORDER BY p.object_id)",
        address.replace('\'', "''")
    )
}

pub(super) fn unique_columns_statement(id: i32) -> String {
    format!(
        "SELECT DISTINCT c.name
         FROM sys.indexes i
         JOIN sys.index_columns k ON k.object_id=i.object_id AND k.index_id=i.index_id
         JOIN sys.columns c ON c.object_id=k.object_id AND c.column_id=k.column_id
         WHERE i.object_id={id} AND i.is_unique=1 AND k.key_ordinal>0
         ORDER BY c.name"
    )
}

/// Group foreign-key rows by constraint. Rows arrive ordered by constraint.
pub(super) fn update_references(rows: &[Row]) -> Result<Vec<MovementUpdateReference>, Error> {
    let mut references: Vec<MovementUpdateReference> = Vec::new();
    for row in rows {
        let action = match text(row, 3)? {
            "CASCADE" => "CASCADE",
            "SET_NULL" => "SET NULL",
            "SET_DEFAULT" => "SET DEFAULT",
            _ => return Err(Error::new(Kind::UnsupportedType)),
        };
        let (constraint, schema, table, column) =
            (text(row, 0)?, text(row, 1)?, text(row, 2)?, text(row, 4)?);
        match references.last_mut() {
            Some(last)
                if last.constraint == constraint
                    && last.schema == schema
                    && last.table == table =>
            {
                last.columns.push(column.into());
            }
            _ => references.push(MovementUpdateReference {
                constraint: constraint.into(),
                schema: schema.into(),
                table: table.into(),
                action: action.into(),
                columns: vec![column.into()],
            }),
        }
    }
    Ok(references)
}

/// The permission and existence facts. Any other shape is an error, never
/// a pass.
/// Whether the session is sysadmin or dbo, whether it has VIEW DEFINITION
/// on the table, whether the table has triggers, and its row filter.
pub(super) fn facts(rows: &[Row]) -> Result<(bool, bool, bool, Option<String>), Error> {
    let [row] = rows else {
        return Err(Error::new(Kind::TargetChanged));
    };
    let flag = |index: usize| match row.get(index) {
        Some(Value::Int64(value)) if value == "1" => Ok(true),
        Some(Value::Int64(value)) if value == "0" => Ok(false),
        // HAS_PERMS_BY_NAME returns NULL for a securable it cannot resolve.
        Some(Value::Null) => Ok(false),
        _ => Err(Error::new(Kind::UnsupportedType)),
    };
    let triggers = match row.get(2) {
        Some(Value::Bool(value)) => *value,
        _ => return Err(Error::new(Kind::UnsupportedType)),
    };
    let filter = match row.get(3) {
        Some(Value::Null) => None,
        Some(Value::Text(policy)) => Some(policy.clone()),
        _ => return Err(Error::new(Kind::UnsupportedType)),
    };
    if row.len() != 4 {
        return Err(Error::new(Kind::UnsupportedType));
    }
    Ok((flag(0)?, flag(1)?, triggers, filter))
}

impl Session {
    /// Read the transfer guards of `table`. Any failure is returned, so the
    /// caller ends the review instead of skipping a check.
    pub async fn movement_guards(&mut self, table: &GridTable) -> Result<MovementGuards, Error> {
        let id = table.object_id;
        let rows = self
            .movement_rows(&facts_statement(id, &table.address()), 1)
            .await?;
        let (privileged, table_definition, triggers, row_filter) = facts(&rows)?;
        let update_references = update_references(
            &self
                .movement_rows(&references_statement(id), REFERENCE_ROWS)
                .await?,
        )?;
        // A foreign key is listed only to logins with a permission on its own
        // table. A DENY on a schema hides its rows even from a login with
        // VIEW DEFINITION on the database, so only sysadmin and dbo, whom no
        // DENY applies to, prove that none is hidden.
        let unlisted_reference_columns = if privileged {
            Vec::new()
        } else {
            self.movement_rows(&unique_columns_statement(id), UNIQUE_COLUMNS)
                .await?
                .iter()
                .map(|row| text(row, 0).map(str::to_owned))
                .collect::<Result<_, _>>()?
        };
        Ok(MovementGuards {
            update_references,
            unlisted_reference_columns,
            triggers,
            // HAS_PERMS_BY_NAME on the table already counts a database-level
            // GRANT and also any DENY on the table or its schema.
            triggers_visible: table_definition,
            row_filter,
            // A DENY on a schema can hide its policies, as for foreign keys.
            policies_visible: privileged,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Value {
        Value::Text(value.into())
    }

    #[test]
    fn foreign_key_rows_group_by_constraint_and_name_their_action() {
        let rows = vec![
            vec![
                text("follows"),
                text("sales"),
                text("child"),
                text("CASCADE"),
                text("code"),
            ],
            vec![
                text("clears"),
                text("sales"),
                text("other"),
                text("SET_NULL"),
                text("region"),
            ],
            vec![
                text("clears"),
                text("sales"),
                text("other"),
                text("SET_NULL"),
                text("part"),
            ],
            vec![
                text("resets"),
                text("dbo"),
                text("third"),
                text("SET_DEFAULT"),
                text("code"),
            ],
        ];
        let references = update_references(&rows).unwrap();
        assert_eq!(
            references
                .iter()
                .map(|r| (
                    r.constraint.as_str(),
                    r.table.as_str(),
                    r.action.as_str(),
                    r.columns.clone()
                ))
                .collect::<Vec<_>>(),
            [
                ("follows", "child", "CASCADE", vec!["code".to_owned()]),
                (
                    "clears",
                    "other",
                    "SET NULL",
                    vec!["region".to_owned(), "part".to_owned()]
                ),
                ("resets", "third", "SET DEFAULT", vec!["code".to_owned()]),
            ]
        );
        // NO_ACTION is filtered by the statement. Anything unexpected is an error.
        assert!(
            update_references(&[vec![
                text("a"),
                text("b"),
                text("c"),
                text("NO_ACTION"),
                text("d")
            ]])
            .is_err()
        );
        assert!(update_references(&[vec![text("a"), Value::Null]]).is_err());
    }

    #[test]
    fn permission_facts_never_pass_on_an_unexpected_reply() {
        let int = |value: &str| Value::Int64(value.into());
        let ok = vec![vec![
            int("1"),
            Value::Null,
            Value::Bool(true),
            text("[rls].[tenants]"),
        ]];
        assert_eq!(
            facts(&ok).unwrap(),
            (true, false, true, Some("[rls].[tenants]".into()))
        );
        assert!(facts(&[]).is_err());
        assert!(facts(&[ok[0].clone(), ok[0].clone()]).is_err());
        let mut odd = ok[0].clone();
        odd[0] = int("2");
        assert!(facts(&[odd]).is_err());
        let mut odd = ok[0].clone();
        odd[2] = Value::Null;
        assert!(facts(&[odd]).is_err());
        let mut odd = ok[0].clone();
        odd[3] = int("1");
        assert!(facts(&[odd]).is_err());
        let mut odd = ok[0].clone();
        odd.push(int("1"));
        assert!(facts(&[odd]).is_err());
    }

    #[test]
    fn statements_use_documented_catalog_views_and_filter_predicates() {
        let facts = facts_statement(42, "[dbo].[O'Hare]");
        assert!(facts.contains("N'[dbo].[O''Hare]'"));
        assert!(facts.contains("IS_SRVROLEMEMBER('sysadmin')=1 OR USER_NAME()=N'dbo'"));
        assert!(facts.contains("sys.security_predicates"));
        assert!(facts.contains("sp.predicate_type=0 AND p.is_enabled=1"));
        assert!(facts.contains("sys.triggers WHERE parent_id=42"));
        let references = references_statement(42);
        assert!(references.contains("fk.referenced_object_id=42"));
        assert!(references.contains("fk.update_referential_action<>0"));
        assert!(unique_columns_statement(42).contains("i.is_unique=1"));
    }

    #[test]
    fn only_complete_empty_guards_are_plain() {
        let plain = MovementGuards {
            triggers_visible: true,
            policies_visible: true,
            ..MovementGuards::default()
        };
        assert!(plain.is_plain());
        for guards in [
            MovementGuards {
                triggers: true,
                ..plain.clone()
            },
            MovementGuards {
                triggers_visible: false,
                ..plain.clone()
            },
            MovementGuards {
                policies_visible: false,
                ..plain.clone()
            },
            MovementGuards {
                row_filter: Some("p".into()),
                ..plain.clone()
            },
            MovementGuards {
                unlisted_reference_columns: vec!["code".into()],
                ..plain.clone()
            },
        ] {
            assert!(!guards.is_plain());
        }
    }
}
