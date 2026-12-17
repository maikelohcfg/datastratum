//! Positive SELECT grammar used only with explicitly approved elevated identities.
use super::{
    RESTRICTED_READ_MAX_SQL_BYTES, RestrictedEngine, RestrictedIdentity, RestrictedReadError,
    RestrictedReadErrorKind,
};
use std::ops::Range;

type Result<T> = std::result::Result<T, RestrictedReadError>;

#[derive(Clone, Copy)]
pub enum Dialect {
    Postgres,
    Mysql,
}

impl Dialect {
    fn delimiter(self) -> char {
        match self {
            Self::Postgres => '"',
            Self::Mysql => '`',
        }
    }

    pub fn quote(self, name: &str) -> String {
        let delimiter = self.delimiter();
        format!(
            "{delimiter}{}{delimiter}",
            name.replace(delimiter, &delimiter.to_string().repeat(2))
        )
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Relation {
    pub schema: String,
    pub name: String,
}

/// A qualified name (`t.c` or `s.t.c`) that must be a real column of the
/// relation its qualifier designates.
#[derive(Debug, PartialEq, Eq)]
pub struct ColumnRef {
    pub relation: Relation,
    pub column: String,
    /// The qualified name as normalised from the statement, for messages.
    pub written: String,
}

pub struct Select {
    pub sql: String,
    pub relations: Vec<Relation>,
    /// PostgreSQL only. A qualified name that is not a column would be read as
    /// a function call on the whole row (`t.row_to_json` is `row_to_json(t)`).
    pub columns: Vec<ColumnRef>,
}

pub fn not_a_column(written: &str) -> RestrictedReadError {
    RestrictedReadError::new(
        RestrictedReadErrorKind::Unsupported,
        format!(
            "`{written}` is not a column of a table in this statement. Approved reads accept qualified names only for existing columns."
        ),
    )
}

pub fn unsupported() -> RestrictedReadError {
    RestrictedReadError::new(
        RestrictedReadErrorKind::Unsupported,
        "Approved reads with this database account support SELECT over ordinary application tables, with built-in comparisons, arithmetic, COUNT(*), joins, grouping and ordering.",
    )
}

/// Compare every observed field and return whether the identity needs the
/// positive SQL grammar. Ordinary restricted identities keep their existing range.
pub fn verify(expected: &RestrictedIdentity, observed: &RestrictedIdentity) -> Result<bool> {
    if observed != expected
        || (observed.engine == RestrictedEngine::Postgresql && observed.login != observed.role)
    {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::SessionChanged,
            "The approved database identity or its observed privileges changed.",
        )
        .infrastructure());
    }
    Ok(restricted_select(observed))
}

/// Keep the grant review, client instructions and native execution in sync.
pub fn restricted_select(observed: &RestrictedIdentity) -> bool {
    observed.superuser
        || observed.reads_other_sessions
        || observed.can_write
        || !observed.assumable_roles.is_empty()
}

#[derive(Clone, Copy)]
enum Kind<'a> {
    Word(&'a str),
    Ident(&'a str),
    String,
    Number(&'a str),
    Symbol(&'a str),
}

struct Token<'a> {
    kind: Kind<'a>,
    span: Range<usize>,
}

fn lex(sql: &str, dialect: Dialect) -> Result<Vec<Token<'_>>> {
    if sql.len() > RESTRICTED_READ_MAX_SQL_BYTES || sql.as_bytes().contains(&0) {
        return Err(unsupported());
    }
    let mut tokens: Vec<Token<'_>> = Vec::new();
    let mut i = 0;
    let quoted_name = dialect.delimiter() as u8;
    let b = sql.as_bytes();
    while let Some(&first) = b.get(i) {
        let start = i;
        i += 1;
        let kind = match first {
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            b'A'..=b'Z' | b'a'..=b'z' | b'_' => {
                while b
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    i += 1;
                }
                Kind::Word(&sql[start..i])
            }
            b'0'..=b'9' => {
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                }
                Kind::Number(&sql[start..i])
            }
            b'\'' => {
                loop {
                    match b.get(i) {
                        Some(b'\'') if b.get(i + 1) == Some(&b'\'') => i += 2,
                        Some(b'\'') => {
                            i += 1;
                            break;
                        }
                        Some(b'\\') | None => return Err(unsupported()),
                        Some(_) => i += 1,
                    }
                }
                Kind::String
            }
            c if c == quoted_name => {
                let end = b[i..]
                    .iter()
                    .position(|&byte| byte == c)
                    .ok_or_else(unsupported)?
                    + i;
                let name = &sql[i..end];
                // A single identifier token has one stable native spelling.
                if name.is_empty()
                    || name
                        .bytes()
                        .any(|byte| byte.is_ascii_control() || byte == b'\\')
                {
                    return Err(unsupported());
                }
                i = end + 1;
                Kind::Ident(name)
            }
            b'-' if b.get(i) == Some(&b'-') => return Err(unsupported()),
            b'/' if b.get(i) == Some(&b'*') => return Err(unsupported()),
            b'<' | b'>' | b'!' if b.get(i) == Some(&b'=') => {
                i += 1;
                Kind::Symbol(&sql[start..i])
            }
            b'<' if b.get(i) == Some(&b'>') => {
                i += 1;
                Kind::Symbol(&sql[start..i])
            }
            b'.' | b',' | b'(' | b')' | b'=' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%'
            | b';' => Kind::Symbol(&sql[start..i]),
            _ => return Err(unsupported()),
        };
        // Adjacent tokens can be an escaped identifier delimiter or a number's
        // exponent in native SQL. Do not reinterpret them as separate names.
        if matches!(kind, Kind::Word(_) | Kind::Ident(_))
            && tokens.last().is_some_and(|token| {
                token.span.end == start
                    && matches!(token.kind, Kind::Word(_) | Kind::Ident(_) | Kind::Number(_))
            })
        {
            return Err(unsupported());
        }
        tokens.push(Token {
            kind,
            span: start..i,
        });
        if tokens.len() > 2048 {
            return Err(unsupported());
        }
    }
    Ok(tokens)
}

struct RelationBinding {
    schema: Option<String>,
    name: String,
    alias: Option<String>,
    edit: usize,
}

struct Parser<'a> {
    dialect: Dialect,
    tokens: Vec<Token<'a>>,
    at: usize,
    edits: Vec<(Range<usize>, String)>,
    relations: Vec<RelationBinding>,
    /// Qualified names: the qualifier's parts and the final name.
    qualified: Vec<(Vec<String>, String)>,
}

impl<'a> Parser<'a> {
    fn kind(&self) -> Option<Kind<'a>> {
        self.tokens.get(self.at).map(|t| t.kind)
    }

    fn word(&self, word: &str) -> bool {
        matches!(self.kind(), Some(Kind::Word(w)) if w.eq_ignore_ascii_case(word))
    }

    fn eat(&mut self, word: &str) -> bool {
        let yes = self.word(word) || matches!(self.kind(), Some(Kind::Symbol(s)) if s == word);
        self.at += usize::from(yes);
        yes
    }

    fn expect(&mut self, word: &str) -> Result<()> {
        self.eat(word).then_some(()).ok_or_else(unsupported)
    }

    fn identifier(&mut self) -> Result<String> {
        let name = match self.kind() {
            Some(Kind::Ident(name)) => name.to_owned(),
            Some(Kind::Word(name)) => match self.dialect {
                Dialect::Postgres => name.to_ascii_lowercase(),
                Dialect::Mysql => name.to_owned(),
            },
            _ => return Err(unsupported()),
        };
        // PostgreSQL truncates identifiers above 63 bytes. Never validate one
        // spelling and let the server bind its truncated spelling.
        if name.len() > 63 {
            return Err(unsupported());
        }
        self.edits
            .push((self.tokens[self.at].span.clone(), self.dialect.quote(&name)));
        self.at += 1;
        Ok(name)
    }

    fn alias(&mut self) -> Result<Option<String>> {
        const CLAUSES: &[&str] = &[
            "FROM", "JOIN", "INNER", "LEFT", "RIGHT", "OUTER", "CROSS", "ON", "WHERE", "GROUP",
            "HAVING", "ORDER", "LIMIT", "OFFSET", "FOR", "LOCK",
        ];
        if self.eat("AS")
            || matches!(self.kind(), Some(Kind::Ident(_)))
            || matches!(self.kind(), Some(Kind::Word(w)) if !CLAUSES.iter().any(|c| w.eq_ignore_ascii_case(c)))
        {
            return self.identifier().map(Some);
        }
        Ok(None)
    }

    fn relation(&mut self) -> Result<()> {
        if matches!(self.dialect, Dialect::Postgres) && self.word("ONLY") {
            return Err(unsupported());
        }
        if matches!(self.dialect, Dialect::Mysql)
            && self.word("DUAL")
            && !matches!(
                self.tokens.get(self.at + 1).map(|t| t.kind),
                Some(Kind::Symbol("."))
            )
        {
            return Err(unsupported());
        }
        let edit = self.edits.len();
        let first = self.identifier()?;
        let (schema, name) = if self.eat(".") {
            (Some(first), self.identifier()?)
        } else {
            (None, first)
        };
        if self.relations.len() == 16 {
            return Err(unsupported());
        }
        let alias = self.alias()?;
        self.relations.push(RelationBinding {
            schema,
            name,
            alias,
            edit,
        });
        Ok(())
    }

    fn atom(&mut self, depth: u8, star: bool) -> Result<()> {
        if depth == 24 {
            return Err(unsupported());
        }
        match self.kind() {
            Some(Kind::Number(_) | Kind::String) => self.at += 1,
            _ if self.eat("NULL") || self.eat("TRUE") || self.eat("FALSE") => {}
            _ if self.eat("+") || self.eat("-") || self.eat("NOT") => {
                self.atom(depth + 1, false)?
            }
            _ if self.eat("(") => {
                self.expr(0, depth + 1, false)?;
                self.expect(")")?;
            }
            _ if star && self.eat("*") => {}
            _ if self.word("COUNT")
                && matches!(
                    self.tokens.get(self.at + 1).map(|t| t.kind),
                    Some(Kind::Symbol("("))
                ) =>
            {
                self.at += 1;
                self.expect("(")?;
                self.expect("*")?;
                self.expect(")")?;
            }
            // These bare tokens are engine expressions, not column names.
            Some(Kind::Word(word))
                if [
                    "CURRENT_USER",
                    "SESSION_USER",
                    "SYSTEM_USER",
                    "USER",
                    "CURRENT_ROLE",
                    "CURRENT_CATALOG",
                    "CURRENT_SCHEMA",
                    "CURRENT_DATE",
                    "CURRENT_TIME",
                    "CURRENT_TIMESTAMP",
                    "LOCALTIME",
                    "LOCALTIMESTAMP",
                ]
                .iter()
                .any(|keyword| word.eq_ignore_ascii_case(keyword)) =>
            {
                return Err(unsupported());
            }
            _ => {
                let mut parts = vec![self.identifier()?];
                for _ in 0..2 {
                    if !self.eat(".") {
                        break;
                    }
                    if star && self.eat("*") {
                        return Ok(());
                    }
                    parts.push(self.identifier()?);
                }
                if let Some(column) = parts.pop().filter(|_| !parts.is_empty()) {
                    self.qualified.push((parts, column));
                }
            }
        }
        Ok(())
    }

    fn expr(&mut self, min: u8, depth: u8, star: bool) -> Result<()> {
        self.atom(depth, star)?;
        loop {
            let precedence = match self.kind() {
                Some(Kind::Word(w)) if w.eq_ignore_ascii_case("OR") => 1,
                Some(Kind::Word(w)) if w.eq_ignore_ascii_case("AND") => 2,
                _ if self.word("IS") || self.word("IN") || self.word("LIKE") => 3,
                Some(Kind::Symbol("=" | "<" | ">" | "<=" | ">=" | "<>" | "!=")) => 3,
                Some(Kind::Symbol("+" | "-")) => 4,
                Some(Kind::Symbol("*" | "/" | "%")) => 5,
                _ => return Ok(()),
            };
            if precedence < min {
                return Ok(());
            }
            if self.eat("IS") {
                self.eat("NOT");
                if !(self.eat("NULL") || self.eat("TRUE") || self.eat("FALSE")) {
                    return Err(unsupported());
                }
            } else if self.eat("IN") {
                self.expect("(")?;
                loop {
                    self.expr(0, depth + 1, false)?;
                    if !self.eat(",") {
                        break;
                    }
                }
                self.expect(")")?;
            } else {
                self.at += 1;
                self.expr(precedence + 1, depth + 1, false)?;
            }
        }
    }

    fn select(&mut self) -> Result<()> {
        self.expect("SELECT")?;
        if !self.eat("DISTINCT") {
            self.eat("ALL");
        }
        // These native SELECT modifiers are outside the grammar. Quoting them
        // could yield a different selection if a table has a same-named column.
        if matches!(self.dialect, Dialect::Mysql)
            && [
                "DISTINCTROW",
                "HIGH_PRIORITY",
                "STRAIGHT_JOIN",
                "SQL_SMALL_RESULT",
                "SQL_BIG_RESULT",
                "SQL_BUFFER_RESULT",
                "SQL_CACHE",
                "SQL_NO_CACHE",
                "SQL_CALC_FOUND_ROWS",
            ]
            .iter()
            .any(|modifier| self.word(modifier))
        {
            return Err(unsupported());
        }
        loop {
            self.expr(0, 0, true)?;
            self.alias()?;
            if !self.eat(",") {
                break;
            }
        }
        if self.eat("FROM") {
            self.relation()?;
            loop {
                if self.eat(",") {
                    self.relation()?;
                    continue;
                }
                if self.eat("CROSS") {
                    self.expect("JOIN")?;
                    self.relation()?;
                    continue;
                }
                if self.eat("LEFT") || self.eat("RIGHT") {
                    self.eat("OUTER");
                    self.expect("JOIN")?;
                } else if self.eat("INNER") {
                    self.expect("JOIN")?;
                } else if !self.eat("JOIN") {
                    break;
                }
                self.relation()?;
                self.expect("ON")?;
                self.expr(0, 0, false)?;
            }
        }
        if self.eat("WHERE") {
            self.expr(0, 0, false)?;
        }
        if self.eat("GROUP") {
            self.expect("BY")?;
            loop {
                self.expr(0, 0, false)?;
                if !self.eat(",") {
                    break;
                }
            }
        }
        if self.eat("HAVING") {
            self.expr(0, 0, false)?;
        }
        if self.eat("ORDER") {
            self.expect("BY")?;
            loop {
                self.expr(0, 0, false)?;
                if !self.eat("ASC") {
                    self.eat("DESC");
                }
                if !self.eat(",") {
                    break;
                }
            }
        }
        if self.eat("LIMIT") {
            self.integer()?;
        }
        if self.eat("OFFSET") {
            self.integer()?;
        }
        self.eat(";");
        (self.at == self.tokens.len())
            .then_some(())
            .ok_or_else(unsupported)
    }

    fn integer(&mut self) -> Result<()> {
        let token = self.tokens.get(self.at).ok_or_else(unsupported)?;
        if !matches!(token.kind, Kind::Number(number) if number.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(unsupported());
        }
        self.at += 1;
        Ok(())
    }
}

pub struct ParsedSelect<'a> {
    sql: &'a str,
    dialect: Dialect,
    edits: Vec<(Range<usize>, String)>,
    bindings: Vec<RelationBinding>,
    qualified: Vec<(Vec<String>, String)>,
}

impl ParsedSelect<'_> {
    pub fn unqualified_relations(&self) -> impl Iterator<Item = &str> {
        self.bindings
            .iter()
            .filter(|b| b.schema.is_none())
            .map(|b| b.name.as_str())
    }

    /// Emit the same expression with exact relation bindings and quoted
    /// identifiers. The submitted bytes remain the audit input.
    pub fn bind(
        mut self,
        database: Option<&str>,
        resolve: impl Fn(&str) -> Option<String>,
    ) -> Result<Select> {
        let mut relations = Vec::with_capacity(self.bindings.len());
        let mut bound = Vec::with_capacity(self.bindings.len());
        for binding in self.bindings {
            let unqualified = binding.schema.is_none();
            let schema = binding
                .schema
                .or_else(|| resolve(&binding.name))
                .ok_or_else(unsupported)?;
            let system = match self.dialect {
                Dialect::Postgres => {
                    let lower = schema.to_ascii_lowercase();
                    lower.starts_with("pg_") || lower == "information_schema"
                }
                Dialect::Mysql => {
                    database != Some(schema.as_str())
                        || ["mysql", "sys", "performance_schema", "information_schema"]
                            .iter()
                            .any(|name| schema.eq_ignore_ascii_case(name))
                }
            };
            if system || schema.is_empty() {
                return Err(unsupported());
            }
            let edit = &mut self.edits[binding.edit].1;
            if unqualified {
                *edit = format!(
                    "{}.{}",
                    self.dialect.quote(&schema),
                    self.dialect.quote(&binding.name)
                );
            }
            if matches!(self.dialect, Dialect::Postgres) {
                edit.insert_str(0, "ONLY ");
            }
            bound.push((binding.alias, schema.clone(), binding.name.clone()));
            relations.push(Relation {
                schema,
                name: binding.name,
            });
        }
        let mut columns = Vec::new();
        if matches!(self.dialect, Dialect::Postgres) {
            // A qualifier names a FROM entry: its alias, or the table name
            // (optionally with its schema) when it has no alias.
            for (qualifier, column) in self.qualified {
                let written = format!("{}.{column}", qualifier.join("."));
                let before = columns.len();
                for (alias, schema, name) in &bound {
                    let designated = match (qualifier.as_slice(), alias) {
                        ([q], Some(alias)) => q == alias,
                        ([q], None) => q == name,
                        ([s, q], None) => s == schema && q == name,
                        _ => false,
                    };
                    if designated {
                        columns.push(ColumnRef {
                            relation: Relation {
                                schema: schema.clone(),
                                name: name.clone(),
                            },
                            column: column.clone(),
                            written: written.clone(),
                        });
                    }
                }
                if columns.len() == before {
                    return Err(not_a_column(&written));
                }
            }
        }
        let mut rendered = String::with_capacity(self.sql.len());
        let mut start = 0;
        for (range, replacement) in self.edits {
            rendered.push_str(&self.sql[start..range.start]);
            rendered.push_str(&replacement);
            start = range.end;
        }
        rendered.push_str(&self.sql[start..]);
        relations.sort();
        relations.dedup();
        Ok(Select {
            sql: rendered,
            relations,
            columns,
        })
    }
}

/// Parse the closed grammar before using any relation names on the server.
pub fn parse(sql: &str, dialect: Dialect) -> Result<ParsedSelect<'_>> {
    let mut parser = Parser {
        dialect,
        tokens: lex(sql, dialect)?,
        at: 0,
        edits: Vec::new(),
        relations: Vec::new(),
        qualified: Vec::new(),
    };
    parser.select()?;
    Ok(ParsedSelect {
        sql,
        dialect,
        edits: parser.edits,
        bindings: parser.relations,
        qualified: parser.qualified,
    })
}

pub fn select(sql: &str, dialect: Dialect, default_schema: &str) -> Result<Select> {
    parse(sql, dialect)?.bind(Some(default_schema), |_| Some(default_schema.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualifying_supported_reads_keeps_exact_identifier_boundaries() {
        let pg = select(
            "SELECT o.customer, COUNT(*) AS total FROM orders o LEFT JOIN sales.items i ON o.id=i.order_id WHERE o.code IN ('A', 'B') AND i.id IS NOT NULL GROUP BY o.customer ORDER BY total DESC LIMIT 10;",
            Dialect::Postgres,
            "public",
        )
        .unwrap();
        assert_eq!(
            pg.relations,
            [
                Relation {
                    schema: "public".into(),
                    name: "orders".into()
                },
                Relation {
                    schema: "sales".into(),
                    name: "items".into()
                },
            ]
        );
        assert!(
            pg.sql
                .contains(r#"FROM ONLY "public"."orders" "o" LEFT JOIN ONLY "sales"."items" "i""#)
        );
        let mysql = select(
            "SELECT u.`user name`, '顧客; O''Neil' FROM `user notes` u",
            Dialect::Mysql,
            "fixture",
        )
        .unwrap();
        assert!(mysql.sql.contains("'顧客; O''Neil'"));
        assert!(mysql.sql.contains("FROM `fixture`.`user notes` `u`"));
    }

    #[test]
    fn postgres_qualified_names_must_designate_a_relation_of_the_statement() {
        let read = select(
            "SELECT t.row_to_json, public.orders.id, x.* FROM orders t, public.orders, items x ORDER BY T.total",
            Dialect::Postgres,
            "public",
        )
        .unwrap();
        let columns: Vec<_> = read
            .columns
            .iter()
            .map(|c| {
                (
                    c.relation.name.as_str(),
                    c.column.as_str(),
                    c.written.as_str(),
                )
            })
            .collect();
        assert_eq!(
            columns,
            [
                ("orders", "row_to_json", "t.row_to_json"),
                ("orders", "id", "public.orders.id"),
                ("orders", "total", "t.total"),
            ]
        );
        for (sql, written) in [
            ("SELECT x.id FROM orders t", "x.id"),
            ("SELECT orders.id FROM orders t", "orders.id"),
            ("SELECT other.orders.id FROM orders", "other.orders.id"),
            ("SELECT t.id.text FROM orders t", "t.id.text"),
        ] {
            let error = select(sql, Dialect::Postgres, "public").err().unwrap();
            assert_eq!(error.kind, RestrictedReadErrorKind::Unsupported);
            assert!(
                error
                    .message
                    .contains(&format!("`{written}` is not a column")),
                "{sql}"
            );
        }
        // MySQL has no attribute notation for functions.
        assert!(
            select("SELECT x.id FROM orders t", Dialect::Mysql, "fixture")
                .unwrap()
                .columns
                .is_empty()
        );
    }

    #[test]
    fn mysql_and_mariadb_bind_only_the_exact_reviewed_database_name() {
        for sql in [
            "SELECT COUNT(*) FROM orders",
            "SELECT COUNT(*) FROM orders_dev.orders",
            "SELECT COUNT(*) FROM `orders_dev`.`orders`",
        ] {
            let read = select(sql, Dialect::Mysql, "orders_dev").unwrap();
            assert_eq!(read.relations[0].schema, "orders_dev");
        }
        for sql in [
            "SELECT COUNT(*) FROM Quality.orders",
            "SELECT COUNT(*) FROM `Quality`.`orders`",
        ] {
            assert_eq!(
                select(sql, Dialect::Mysql, "orders_dev")
                    .err()
                    .unwrap()
                    .kind,
                RestrictedReadErrorKind::Unsupported
            );
            assert!(select(sql, Dialect::Mysql, "Quality").is_ok());
        }
    }

    #[test]
    fn native_syntax_is_never_reinterpreted_as_an_identifier() {
        for sql in [
            "SELECT id FROM ONLY app_table",
            "SELECT current_user FROM app_table",
            "SELECT current_date FROM app_table",
        ] {
            assert!(select(sql, Dialect::Postgres, "public").is_err(), "{sql}");
        }
        let quoted = select(
            r#"SELECT "current_user" FROM "only""#,
            Dialect::Postgres,
            "public",
        )
        .unwrap();
        assert_eq!(
            quoted.sql,
            r#"SELECT "current_user" FROM ONLY "public"."only""#
        );
        for sql in [
            "SELECT 1 FROM DUAL",
            "SELECT SQL_CALC_FOUND_ROWS id FROM app_table",
            "SELECT CURRENT_TIMESTAMP FROM app_table",
        ] {
            assert!(select(sql, Dialect::Mysql, "orders_dev").is_err(), "{sql}");
        }
        assert!(select("SELECT ALL id FROM app_table", Dialect::Mysql, "orders_dev").is_ok());
    }

    #[test]
    fn gateway_admits_only_its_positive_grammar() {
        for dialect in [Dialect::Postgres, Dialect::Mysql] {
            for sql in [
                "SELECT 1; SELECT 2",
                "SELECT * FROM t FOR UPDATE",
                "SELECT * FROM t LOCK IN SHARE MODE",
                "SELECT * FROM t INTO OUTFILE '/tmp/not-a-fixture'",
                "SELECT @variable := 1",
                "SELECT @@sql_mode",
                "SELECT 'a\\b'",
                "SELECT pg_catalog.set_config('role', 'none', false)",
                "SELECT pg_cancel_backend(1)",
                "SELECT pg_read_file('server-file')",
                "SELECT load_file('server-file')",
                "SELECT get_lock('r', 1)",
                "SELECT setval('sequence', 1)",
                "SELECT n FROM t WHERE t.x = eval('SELECT 1')",
                "SELECT * FROM (SELECT 1) x",
                "SELECT n FROM t WHERE x IN (SELECT x FROM secret)",
                "SELECT 1 UNION SELECT 2",
                "SELECT /*+ SET_VAR(x=1) */ 1",
                "SELECT 1 /*! , 2 */",
                "SELECT 1 /*M! , 2 */",
                "SELECT * FROM information_schema.tables",
                "SELECT 1::regclass",
                "SELECT 1e3",
                "SELECT 1 LIMIT 1.5",
                "SELECT a OPERATOR(public.=) b FROM t",
                "WITH x AS (DELETE FROM t RETURNING id) SELECT * FROM x",
                "EXPLAIN ANALYZE SELECT 1",
                "COPY t TO STDOUT",
                "SHOW CREATE USER root",
                "CALL r()",
                "PREPARE x FROM 'SELECT 1'",
            ] {
                assert!(select(sql, dialect, "fixture").is_err(), "{sql}");
            }
            let nested = format!("SELECT {}1{}", "(".repeat(30), ")".repeat(30));
            assert!(select(&nested, dialect, "fixture").is_err());
        }
        assert!(
            select(
                "SELECT * FROM \"pg_catalog\".pg_authid",
                Dialect::Postgres,
                "public"
            )
            .is_err()
        );
        assert!(select("SELECT * FROM `mysql`.`user`", Dialect::Mysql, "fixture").is_err());
        assert!(
            select(
                r#"SELECT 1 FROM "public"."a""b""#,
                Dialect::Postgres,
                "public"
            )
            .is_err()
        );
        assert!(select("SELECT 1 FROM `fixture`.`a``b`", Dialect::Mysql, "fixture").is_err());
        assert!(
            select(
                "SELECT * FROM another.normal_table",
                Dialect::Mysql,
                "fixture"
            )
            .is_err()
        );
    }
}
