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
            let tokens = tokens(line);
            match tokens.as_deref() {
                Some([Token::Word(verb), rest @ ..]) if verb == "REVOKE" => {
                    match revoked_schema(rest) {
                        Some(schema) => {
                            if let Some(revoked) = &mut grants.revoked {
                                revoked.push(schema);
                            }
                        }
                        None => grants.revoked = None,
                    }
                }
                Some([Token::Word(verb), rest @ ..]) if verb == "GRANT" => {
                    // Role grants such as GRANT `r`@`%` TO ... name no object,
                    // and a line that is not understood proves nothing.
                    match granted(rest) {
                        Some((privileges, Object::Global)) => grants.global.extend(privileges),
                        Some((privileges, Object::Schema(schema))) => {
                            grants.schemas.push((schema, privileges));
                        }
                        Some((privileges, Object::Table(schema, table))) => {
                            grants.tables.push((schema, table, privileges));
                        }
                        None => {}
                    }
                }
                // A REVOKE line that cannot be read stops every global proof.
                None if line.starts_with("REVOKE") => grants.revoked = None,
                _ => {}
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

/// One lexical element of a SHOW GRANTS line.
#[derive(Debug, PartialEq)]
enum Token {
    /// An unquoted keyword, such as GRANT, ALL or PRIVILEGES.
    Word(String),
    /// A backtick-quoted identifier with doubled backticks undone.
    Name(String),
    /// A single-quoted string, such as a host or a password hash.
    Text,
    /// One of `,` `(` `)` `.` `*` `@`.
    Mark(char),
}

/// Splits a SHOW GRANTS line so that every reader agrees where a quoted
/// name ends. `None` for anything else, such as an unterminated quote or a
/// double-quoted name under ANSI_QUOTES.
fn tokens(line: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' => {}
            ',' | '(' | ')' | '.' | '*' | '@' => tokens.push(Token::Mark(c)),
            '`' => {
                let mut name = String::new();
                loop {
                    match chars.next()? {
                        '`' if chars.peek() == Some(&'`') => {
                            chars.next();
                            name.push('`');
                        }
                        '`' => break,
                        c => name.push(c),
                    }
                }
                tokens.push(Token::Name(name));
            }
            '\'' => {
                loop {
                    match chars.next()? {
                        '\\' => {
                            chars.next()?;
                        }
                        '\'' if chars.peek() == Some(&'\'') => {
                            chars.next();
                        }
                        '\'' => break,
                        _ => {}
                    }
                }
                tokens.push(Token::Text);
            }
            c if c.is_ascii_alphanumeric() || c == '_' => {
                let mut word = c.to_string();
                while let Some(&next) = chars.peek() {
                    if !(next.is_ascii_alphanumeric() || next == '_') {
                        break;
                    }
                    word.push(next);
                    chars.next();
                }
                tokens.push(Token::Word(word.to_ascii_uppercase()));
            }
            _ => return None,
        }
    }
    Some(tokens)
}

fn is_word(token: Option<&Token>, word: &str) -> bool {
    matches!(token, Some(Token::Word(found)) if found == word)
}

/// The table-wide privileges before ON, and the object after it, of
/// ``GRANT SELECT, TRIGGER, INSERT (`a`) ON `db`.`t` TO ...``. Column
/// privileges are left out: they cover only their columns.
fn granted(tokens: &[Token]) -> Option<(Vec<String>, Object)> {
    let mut privileges = Vec::new();
    let mut index = 0;
    loop {
        let mut words = Vec::new();
        while let Some(Token::Word(word)) = tokens.get(index) {
            if word == "ON" && !words.is_empty() {
                break;
            }
            words.push(word.clone());
            index += 1;
        }
        if words.is_empty() {
            return None;
        }
        if tokens.get(index) == Some(&Token::Mark('(')) {
            // A column list holds names separated by commas, nothing else.
            index += 1;
            loop {
                let (Some(Token::Name(_)), Some(Token::Mark(mark))) =
                    (tokens.get(index), tokens.get(index + 1))
                else {
                    return None;
                };
                index += 2;
                match mark {
                    ',' => {}
                    ')' => break,
                    _ => return None,
                }
            }
        } else {
            privileges.push(words.join(" "));
        }
        match tokens.get(index) {
            Some(Token::Mark(',')) => index += 1,
            Some(Token::Word(word)) if word == "ON" => break,
            _ => return None,
        }
    }
    let (object, rest) = object(&tokens[index + 1..])?;
    is_word(rest.first(), "TO").then_some((privileges, object))
}

enum Object {
    Global,
    Schema(String),
    Table(String, String),
}

/// `*.*`, `` `db`.* `` or `` `db`.`t` `` and the tokens after it. Routines,
/// proxies and anything else return `None` and prove nothing.
fn object(tokens: &[Token]) -> Option<(Object, &[Token])> {
    use Token::{Mark, Name};
    match tokens {
        [Mark('*'), Mark('.'), Mark('*'), rest @ ..] => Some((Object::Global, rest)),
        [Name(schema), Mark('.'), Mark('*'), rest @ ..] => {
            Some((Object::Schema(schema.clone()), rest))
        }
        [Name(schema), Mark('.'), Name(table), rest @ ..] => {
            Some((Object::Table(schema.clone(), table.clone()), rest))
        }
        _ => None,
    }
}

/// The schema of a MySQL partial revoke, such as
/// ``REVOKE TRIGGER ON `sales`.* FROM `u`@`%` ``.
fn revoked_schema(tokens: &[Token]) -> Option<String> {
    let on = tokens
        .iter()
        .position(|token| matches!(token, Token::Word(word) if word == "ON"))?;
    // Partial revokes name privileges only, never columns or other names.
    if !tokens[..on]
        .iter()
        .all(|token| matches!(token, Token::Word(_) | Token::Mark(',')))
    {
        return None;
    }
    match object(&tokens[on + 1..])? {
        (Object::Schema(schema), rest) if is_word(rest.first(), "FROM") => Some(schema),
        _ => None,
    }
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
    fn quoted_names_never_read_as_privileges() {
        // Column privileges only, on a column whose name looks like a list.
        for name in ["q), TRIGGER, INSERT (z", "q), ALL PRIVILEGES, INSERT (z"] {
            let line = format!("GRANT SELECT (`{name}`), INSERT (`id`) ON `db`.`rv_t` TO `u`@`%`");
            let held = grants(&[&line]);
            assert!(!held.sees_triggers("db", "rv_t"), "{line}");
            assert_eq!(held.tables, [("db".into(), "rv_t".into(), vec![])]);
        }
        // Doubled backticks, as SHOW GRANTS prints them on both engines.
        let held = grants(&[
            "GRANT SELECT (`a``b`, `q), TRIGGER, INSERT (z`), INSERT (`id`) ON `db`.`t``x` TO `u`@`%`",
            "GRANT TRIGGER ON `we``ird,(db)`.* TO `u`@`%`",
            "GRANT SELECT ON `x ON *.* TO`.* TO `u`@`%`",
        ]);
        assert!(!held.sees_triggers("db", "t`x"));
        assert!(held.sees_triggers("we`ird,(db)", "any"));
        assert!(!held.sees_triggers("x ON *.* TO", "any"));
        assert!(held.global.is_empty());
        // A revoke whose schema holds a comma and parentheses is read whole.
        let held = grants(&[
            "GRANT SELECT, TRIGGER ON *.* TO `u`@`%`",
            "REVOKE TRIGGER ON `we``ird,(db)`.* FROM `u`@`%`",
        ]);
        assert_eq!(held.revoked.as_deref().unwrap(), ["we`ird,(db)"]);
        assert!(!held.sees_triggers("we`ird,(db)", "t"));
        assert!(held.sees_triggers("other", "t"));
        // Lines that are not understood prove nothing.
        for line in [
            "GRANT TRIGGER ON \"db\".* TO \"u\"@\"%\"",
            "GRANT TRIGGER ON `db.* TO `u`@`%`",
            "GRANT SELECT (`a`, TRIGGER) ON `db`.`t` TO `u`@`%`",
        ] {
            let held = grants(&[line]);
            assert!(!held.sees_triggers("db", "t"), "{line}");
        }
        let held = grants(&[
            "GRANT TRIGGER ON *.* TO `u`@`%`",
            "REVOKE TRIGGER ON \"db\".* FROM `u`@`%`",
        ]);
        assert!(!held.sees_triggers("other", "t"));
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
