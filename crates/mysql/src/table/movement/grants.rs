//! What this session may see in INFORMATION_SCHEMA, read from its grants.
//!
//! INFORMATION_SCHEMA hides triggers and foreign keys of objects the session
//! holds no privilege on, without saying so. These grants prove when an
//! empty or short answer is complete. Anything not understood proves nothing.

use super::MovementUpdateReference;
use crate::{Family, table::Res};
use mysql_async::{Conn, prelude::Queryable};

/// Privileges that make a table visible in INFORMATION_SCHEMA.
const TABLE_PRIVILEGES: &[&str] = &[
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "CREATE",
    "DROP",
    "REFERENCES",
    "INDEX",
    "ALTER",
    "CREATE VIEW",
    "SHOW VIEW",
    "TRIGGER",
];

#[derive(Debug, Default)]
pub(super) struct Grants {
    global: Vec<String>,
    schemas: Vec<(String, Vec<String>)>,
    tables: Vec<(String, String, Vec<String>)>,
    /// Schemas named by MySQL partial revokes. `None` when a REVOKE line
    /// could not be understood, so no global privilege proves anything.
    revoked: Option<Vec<String>>,
}

impl Grants {
    /// The grants of the account and of the roles active in this session.
    /// `None` when they cannot be read, which proves nothing.
    pub(super) async fn load(conn: &mut Conn, family: Option<Family>) -> Res<Option<Self>> {
        let lines = match family {
            Some(Family::Mysql) => {
                // CURRENT_ROLE() quotes the active roles as SHOW GRANTS expects
                // them, and USING includes the roles granted to those roles.
                let Ok(Some(roles)) = conn.query_first::<String, _>("SELECT CURRENT_ROLE()").await
                else {
                    return Ok(None);
                };
                let statement = if roles == "NONE" {
                    "SHOW GRANTS".to_owned()
                } else if roles.starts_with('`') {
                    format!("SHOW GRANTS FOR CURRENT_USER() USING {roles}")
                } else {
                    return Ok(None);
                };
                match conn.query::<String, _>(statement).await {
                    Ok(lines) => lines,
                    Err(_) => return Ok(None),
                }
            }
            Some(Family::Mariadb) => {
                let Ok(mut lines) = conn.query::<String, _>("SHOW GRANTS").await else {
                    return Ok(None);
                };
                // ENABLED_ROLES holds the current role and every role granted to it.
                // It holds one NULL row while no role is set.
                let Ok(roles) = conn
                    .query::<Option<String>, _>(
                        "SELECT ROLE_NAME FROM information_schema.ENABLED_ROLES",
                    )
                    .await
                else {
                    return Ok(None);
                };
                for role in roles.into_iter().flatten() {
                    let statement = format!("SHOW GRANTS FOR `{}`", role.replace('`', "``"));
                    match conn.query::<String, _>(statement).await {
                        Ok(more) => lines.extend(more),
                        Err(_) => return Ok(None),
                    }
                }
                lines
            }
            None => return Ok(None),
        };
        Ok(Some(Self::parse(&lines)))
    }

    pub(super) fn parse(lines: &[String]) -> Self {
        let mut grants = Self {
            revoked: Some(Vec::new()),
            ..Self::default()
        };
        for line in lines {
            if let Some(rest) = line.strip_prefix("REVOKE ") {
                match revoked_schema(rest) {
                    Some(schema) => {
                        if let Some(revoked) = &mut grants.revoked {
                            revoked.push(schema);
                        }
                    }
                    None => grants.revoked = None,
                }
                continue;
            }
            let Some(rest) = line.strip_prefix("GRANT ") else {
                continue;
            };
            // Role grants such as GRANT `r`@`%` TO ... name no object.
            let Some(on) = outside_quotes(rest, " ON ") else {
                continue;
            };
            let privileges = privileges(&rest[..on]);
            let object = &rest[on + 4..];
            let Some(to) = outside_quotes(object, " TO ") else {
                continue;
            };
            match parse_object(&object[..to]) {
                Some(Object::Global) => grants.global.extend(privileges),
                Some(Object::Schema(schema)) => grants.schemas.push((schema, privileges)),
                Some(Object::Table(schema, table)) => {
                    grants.tables.push((schema, table, privileges));
                }
                None => {}
            }
        }
        grants
    }

    fn global_holds(&self, privilege: &str) -> bool {
        holds(&self.global, privilege)
    }

    /// Whether a global privilege counts in `database`: no partial revoke
    /// may name it, and every revoke line must have been understood.
    fn unrestricted_in(&self, database: &str) -> bool {
        self.revoked.as_ref().is_some_and(|schemas| {
            !schemas
                .iter()
                .any(|schema| schema.to_lowercase() == database.to_lowercase())
        })
    }

    /// TRIGGER on the table, its schema, or globally without a partial
    /// revoke on its schema, makes every trigger of the table visible.
    pub(super) fn sees_triggers(&self, database: &str, table: &str) -> bool {
        (self.global_holds("TRIGGER") && self.unrestricted_in(database))
            || self
                .schemas
                .iter()
                .any(|(schema, held)| schema == database && holds(held, "TRIGGER"))
            || self.tables.iter().any(|(schema, name, held)| {
                schema == database && name == table && holds(held, "TRIGGER")
            })
    }

    /// A global table privilege that no partial revoke restricts makes the
    /// foreign keys of every table visible in INFORMATION_SCHEMA.
    pub(super) fn sees_every_table(&self) -> bool {
        TABLE_PRIVILEGES
            .iter()
            .any(|privilege| self.global_holds(privilege))
            && self.revoked.as_ref().is_some_and(Vec::is_empty)
    }

    /// PROCESS is global only and cannot be partially revoked. It reads
    /// every InnoDB foreign key on the server, whatever the table grants.
    pub(super) fn reads_innodb_dictionary(&self) -> bool {
        self.global_holds("PROCESS")
    }
}

fn holds(held: &[String], privilege: &str) -> bool {
    held.iter()
        .any(|item| item == privilege || item == "ALL PRIVILEGES" || item == "ALL")
}

/// The privilege names of a grant, without column lists or WITH clauses.
/// A column privilege such as `SELECT (a)` covers only those columns and is
/// kept with its list, so it matches no table-wide name.
fn privileges(list: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for c in list.chars() {
        match c {
            '(' => {
                depth += 1;
                current.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            ',' if depth == 0 => {
                names.push(current.trim().to_owned());
                current.clear();
            }
            _ => current.push(c),
        }
    }
    names.push(current.trim().to_owned());
    names.retain(|name| !name.is_empty());
    names
}

enum Object {
    Global,
    Schema(String),
    Table(String, String),
}

/// `*.*`, `` `db`.* `` or `` `db`.`t` ``. Routines, proxies and anything else
/// return `None` and prove nothing.
fn parse_object(object: &str) -> Option<Object> {
    if object == "*.*" {
        return Some(Object::Global);
    }
    let (schema, rest) = quoted(object)?;
    let rest = rest.strip_prefix('.')?;
    if rest == "*" {
        return Some(Object::Schema(schema));
    }
    match quoted(rest)? {
        (table, "") => Some(Object::Table(schema, table)),
        _ => None,
    }
}

/// A leading backtick-quoted identifier and the text after it.
fn quoted(text: &str) -> Option<(String, &str)> {
    let body = text.strip_prefix('`')?;
    let mut name = String::new();
    let mut chars = body.char_indices().peekable();
    loop {
        let (index, c) = chars.next()?;
        if c != '`' {
            name.push(c);
        } else if chars.peek().is_some_and(|(_, next)| *next == '`') {
            chars.next();
            name.push('`');
        } else {
            return Some((name, &body[index + 1..]));
        }
    }
}

/// The schema of a MySQL partial revoke, such as
/// ``REVOKE TRIGGER ON `sales`.* FROM `u`@`%` ``.
fn revoked_schema(rest: &str) -> Option<String> {
    let on = outside_quotes(rest, " ON ")?;
    let (schema, after) = quoted(&rest[on + 4..])?;
    after.starts_with(".* FROM ").then_some(schema)
}

/// The byte position of `needle` outside backtick-quoted identifiers.
fn outside_quotes(text: &str, needle: &str) -> Option<usize> {
    let mut quoted = false;
    for (index, c) in text.char_indices() {
        if c == '`' {
            quoted = !quoted;
        } else if !quoted && text[index..].starts_with(needle) {
            return Some(index);
        }
    }
    None
}

/// InnoDB names a table `database/table` in its dictionary. MySQL 8 writes
/// the names as they are. MariaDB writes every character outside
/// `[0-9A-Za-z_]` as `@` and four hex digits, and characters outside ASCII
/// with other codes, so those return `None` and the dictionary proves
/// nothing for that table.
pub(super) fn innodb_name(family: Family, database: &str, table: &str) -> Option<String> {
    if family == Family::Mysql {
        // MySQL forbids `/` in database and table names, so the split is exact.
        return (!database.contains('/') && !table.contains('/'))
            .then(|| format!("{database}/{table}"));
    }
    let mut encoded = String::new();
    for (index, part) in [database, table].into_iter().enumerate() {
        if index == 1 {
            encoded.push('/');
        }
        for c in part.chars() {
            if c.is_ascii_alphanumeric() || c == '_' {
                encoded.push(c);
            } else if c.is_ascii() {
                encoded.push_str(&format!("@{:04x}", c as u32));
            } else {
                return None;
            }
        }
    }
    Some(encoded)
}

/// Reverses [`innodb_name`] for display, leaving any other code as written.
pub(super) fn innodb_part(family: Family, encoded: &str) -> String {
    if family == Family::Mysql {
        return encoded.to_owned();
    }
    let mut name = String::new();
    let mut rest = encoded;
    while let Some(at) = rest.find('@') {
        name.push_str(&rest[..at]);
        let code = rest
            .get(at + 1..at + 5)
            .filter(|code| code.chars().all(|c| c.is_ascii_hexdigit()));
        match code
            .and_then(|code| u32::from_str_radix(code, 16).ok())
            .and_then(char::from_u32)
            .filter(char::is_ascii)
        {
            Some(c) => {
                name.push(c);
                rest = &rest[at + 5..];
            }
            None => {
                name.push('@');
                rest = &rest[at + 1..];
            }
        }
    }
    name.push_str(rest);
    name
}

/// Every InnoDB foreign key on the server that rewrites rows of
/// `database.table` on update, read from the InnoDB dictionary. `None` when
/// the dictionary cannot be read or the name cannot be encoded.
pub(super) async fn innodb_update_references(
    conn: &mut Conn,
    family: Option<Family>,
    database: &str,
    table: &str,
    limit: usize,
) -> Res<Option<Vec<MovementUpdateReference>>> {
    let (family, foreign, columns) = match family {
        Some(Family::Mysql) => (Family::Mysql, "INNODB_FOREIGN", "INNODB_FOREIGN_COLS"),
        Some(Family::Mariadb) => (
            Family::Mariadb,
            "INNODB_SYS_FOREIGN",
            "INNODB_SYS_FOREIGN_COLS",
        ),
        None => return Ok(None),
    };
    let Some(name) = innodb_name(family, database, table) else {
        return Ok(None);
    };
    // TYPE flags: 4 is ON UPDATE CASCADE and 8 is ON UPDATE SET NULL.
    // Names are compared without case, which can only add references.
    let rows: Vec<(String, String, u32, String)> = match conn
        .exec(
            format!(
                "SELECT f.ID, f.FOR_NAME, f.TYPE, c.REF_COL_NAME \
                 FROM information_schema.{foreign} f JOIN information_schema.{columns} c ON c.ID=f.ID \
                 WHERE LOWER(f.REF_NAME)=LOWER(?) AND (f.TYPE & 12)<>0 \
                 ORDER BY f.ID, c.POS LIMIT {}",
                limit + 1
            ),
            (name,),
        )
        .await
    {
        Ok(rows) => rows,
        Err(_) => return Ok(None),
    };
    if rows.len() > limit {
        return Ok(None);
    }
    let mut references: Vec<(String, MovementUpdateReference)> = Vec::new();
    for (id, referencing, kind, column) in rows {
        match references.last_mut() {
            Some((last, reference)) if *last == id => reference.columns.push(column),
            _ => {
                let (schema, table) = referencing.split_once('/').unwrap_or(("", &referencing));
                let constraint = id.split_once('/').map_or(id.as_str(), |(_, name)| name);
                references.push((
                    id.clone(),
                    MovementUpdateReference {
                        schema: innodb_part(family, schema),
                        table: innodb_part(family, table),
                        constraint: constraint.to_owned(),
                        action: if kind & 4 != 0 { "CASCADE" } else { "SET NULL" }.to_owned(),
                        columns: vec![column],
                    },
                ));
            }
        }
    }
    Ok(Some(
        references
            .into_iter()
            .map(|(_, reference)| reference)
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::{Grants, innodb_name, innodb_part};
    use crate::Family::{Mariadb, Mysql};

    fn grants(lines: &[&str]) -> Grants {
        Grants::parse(
            &lines
                .iter()
                .map(|line| (*line).to_owned())
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn partial_revokes_restrict_global_privileges() {
        let held = grants(&[
            "GRANT SELECT, INSERT, TRIGGER ON *.* TO `u`@`%`",
            "REVOKE TRIGGER ON `sales`.* FROM `u`@`%`",
            "REVOKE SELECT ON `odd``name ON x`.* FROM `u`@`%`",
        ]);
        assert!(!held.sees_triggers("sales", "t"));
        assert!(!held.sees_triggers("SALES", "t"));
        assert!(held.sees_triggers("other", "t"));
        assert!(!held.sees_every_table());
        assert_eq!(held.revoked.as_deref().unwrap(), ["sales", "odd`name ON x"]);
        // A REVOKE line that is not understood proves nothing globally.
        let unclear = grants(&[
            "GRANT TRIGGER, SELECT ON *.* TO `u`@`%`",
            "REVOKE SELECT ON `sales`.`t` FROM `u`@`%`",
        ]);
        assert!(!unclear.sees_triggers("other", "t"));
        assert!(!unclear.sees_every_table());
    }

    #[test]
    fn schema_table_and_column_grants_prove_only_their_scope() {
        let held = grants(&[
            "GRANT USAGE ON *.* TO `u`@`%`",
            "GRANT ALL PRIVILEGES ON `sales`.* TO `u`@`%`",
            "GRANT SELECT (`a`, `b`), TRIGGER ON `crm`.`people` TO `u`@`%`",
            "GRANT TRIGGER ON PROCEDURE `crm`.`p` TO `u`@`%`",
            "GRANT `reporting`@`%` TO `u`@`%`",
        ]);
        assert!(held.sees_triggers("sales", "anything"));
        assert!(held.sees_triggers("crm", "people"));
        assert!(!held.sees_triggers("crm", "orders"));
        assert!(!held.sees_every_table());
        assert!(!held.reads_innodb_dictionary());
        let process = grants(&["GRANT PROCESS ON *.* TO `u`@`%`"]);
        assert!(process.reads_innodb_dictionary());
        assert!(!process.sees_every_table());
    }

    #[test]
    fn mariadb_grants_cannot_be_read_as_restrictions() {
        // MariaDB has no partial revokes. Its password clause and role
        // grants name no object and change nothing.
        let held = grants(&[
            "GRANT SELECT, TRIGGER ON *.* TO `u`@`%` IDENTIFIED BY PASSWORD '*AB'",
            "GRANT `reporting` TO `u`@`%`",
            "GRANT DELETE ON `sales`.* TO `reporting`",
        ]);
        assert!(held.sees_every_table());
        assert!(held.sees_triggers("sales", "t"));
    }

    #[test]
    fn innodb_names_encode_characters_outside_identifiers() {
        assert_eq!(
            innodb_name(Mariadb, "db_1", "Parent").unwrap(),
            "db_1/Parent"
        );
        assert_eq!(
            innodb_name(Mariadb, "my-db", "a b$").unwrap(),
            "my@002ddb/a@0020b@0024"
        );
        assert_eq!(innodb_name(Mariadb, "db", "café"), None);
        assert_eq!(innodb_part(Mariadb, "a@0020b@0024"), "a b$");
        assert_eq!(innodb_part(Mariadb, "x@0G"), "x@0G");
        // MySQL 8 keeps the names as written, checked on 8.4.13.
        assert_eq!(
            innodb_name(Mysql, "my-db", "café$x").unwrap(),
            "my-db/café$x"
        );
        assert_eq!(innodb_part(Mysql, "a@0020b"), "a@0020b");
    }
}
