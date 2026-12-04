//! Boundaries for a verified UTF-8 MySQL or MariaDB editor. SQL grammar and execution
//! belong to the server, using one prepared statement per returned source range.
use crate::{MAX_SQL_BYTES, MAX_STATEMENTS, Scope, Statement};
use datastratum_core::{EditorRange, MysqlEditorOutline, MysqlEditorOutlineEntry};
use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("The SQL draft exceeds 512 KiB.")]
    TooLarge,
    #[error("The SQL draft contains more than 128 statements.")]
    TooManyStatements,
    #[error("The SQL draft exceeds the editor token budget.")]
    TooComplex,
    #[error("The editor range is outside the draft or splits a Unicode character.")]
    InvalidRange,
    #[error("Place the caret on a SQL statement or select complete statements.")]
    Empty,
    #[error("Select complete SQL statements, including all of their clauses.")]
    IncompleteSelection,
    #[error("The SQL text contains an ambiguous boundary or an unterminated quote or comment.")]
    Boundary,
    #[error("Use DELIMITER ;, $$ or // on its own line between SQL statements.")]
    Delimiter,
    #[error("Use an explicit custom delimiter for a complete stored program or compound block.")]
    Compound,
    #[error(
        "This editor cannot dispatch this client command, executable comment or optimizer hint."
    )]
    ClientCommand,
    #[error("Open another verified session to change the database, character set or SQL mode.")]
    SessionSetting,
    #[error("The editor cannot confirm statement boundaries in this SQL mode.")]
    Mode,
    #[error("Formatting would change SQL tokens, identifiers, comments or statement boundaries.")]
    FormatChanged,
}

#[derive(Default, Clone, Copy)]
struct Mode {
    ansi_quotes: bool,
    no_backslash_escapes: bool,
}

impl Mode {
    fn parse(mode: &str) -> Result<Self, Error> {
        let mut flags = Self::default();
        if mode.is_empty() {
            return Ok(flags);
        }
        if mode.len() > 2048 {
            return Err(Error::Mode);
        }
        for flag in mode.split(',') {
            match flag.trim().to_ascii_uppercase().as_str() {
                "ANSI_QUOTES" | "ANSI" => flags.ansi_quotes = true,
                "NO_BACKSLASH_ESCAPES" => flags.no_backslash_escapes = true,
                "ALLOW_INVALID_DATES"
                | "EMPTY_STRING_IS_NULL"
                | "ERROR_FOR_DIVISION_BY_ZERO"
                | "HIGH_NOT_PRECEDENCE"
                | "IGNORE_BAD_TABLE_OPTIONS"
                | "IGNORE_SPACE"
                | "NO_AUTO_CREATE_USER"
                | "NO_AUTO_VALUE_ON_ZERO"
                | "NO_DIR_IN_CREATE"
                | "NO_ENGINE_SUBSTITUTION"
                | "NO_FIELD_OPTIONS"
                | "NO_KEY_OPTIONS"
                | "NO_TABLE_OPTIONS"
                | "NO_UNSIGNED_SUBTRACTION"
                | "NO_ZERO_DATE"
                | "NO_ZERO_IN_DATE"
                | "ONLY_FULL_GROUP_BY"
                | "PAD_CHAR_TO_FULL_LENGTH"
                | "PIPES_AS_CONCAT"
                | "REAL_AS_FLOAT"
                | "SIMULTANEOUS_ASSIGNMENT"
                | "STRICT_ALL_TABLES"
                | "STRICT_TRANS_TABLES"
                | "TIME_ROUND_FRACTIONAL"
                | "TIME_TRUNCATE_FRACTIONAL"
                | "TRADITIONAL" => (),
                // Compatibility modes can introduce other quoting and procedural grammars.
                _ => return Err(Error::Mode),
            }
        }
        Ok(flags)
    }
}

/// An observed empty mode is valid. The host separately verifies the character sets and database.
pub fn validate_mode(mode: &str) -> Result<(), Error> {
    Mode::parse(mode).map(|_| ())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Literal,
    Identifier,
    Symbol,
    Comment,
    Directive,
    End,
}

struct Token {
    kind: Kind,
    span: Range<usize>,
}

struct Unit {
    // Dispatch never includes the client delimiter. through includes it for caret ownership.
    dispatch: Range<usize>,
    core: Range<usize>,
    through: usize,
}

struct Document<'a> {
    text: &'a str,
    tokens: Vec<Token>,
    units: Vec<Unit>,
}

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | 0x80..=0xff)
}

fn quote_end(input: &[u8], start: usize, backslash: bool) -> Result<usize, Error> {
    let quote = input[start];
    let mut i = start + 1;
    while let Some(&b) = input.get(i) {
        i += 1;
        if b == quote {
            if input.get(i) != Some(&quote) {
                return Ok(i);
            }
            i += 1;
        } else if b == b'\\' && backslash {
            i += 1;
        }
    }
    Err(Error::Boundary)
}

fn line_end(input: &[u8], start: usize) -> Result<usize, Error> {
    let end = input[start..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(input.len(), |n| start + n);
    let content_end = if end < input.len() && end > start && input[end - 1] == b'\r' {
        end - 1
    } else {
        end
    };
    // mysql and client-side line readers can disagree on a solitary carriage return.
    if input[start..content_end].contains(&b'\r') {
        return Err(Error::Boundary);
    }
    Ok(content_end)
}

fn symbol_len(input: &[u8]) -> usize {
    [
        b"<=>".as_slice(),
        b"->>",
        b"!=",
        b"<>",
        b">=",
        b"<=",
        b":=",
        b"||",
        b"&&",
        b"<<",
        b">>",
        b"->",
        b"@@",
    ]
    .iter()
    .find(|s| input.starts_with(s))
    .map_or(1, |s| s.len())
}

impl<'a> Document<'a> {
    fn parse(text: &'a str, mode: Mode) -> Result<Self, Error> {
        if text.len() > MAX_SQL_BYTES {
            return Err(Error::TooLarge);
        }
        let b = text.as_bytes();
        if b.contains(&0) {
            return Err(Error::Boundary);
        }
        let mut doc = Self {
            text,
            tokens: Vec::new(),
            units: Vec::new(),
        };
        let (mut i, mut first_byte, mut first_token) = (0, 0, 0);
        let mut delimiter = ";";
        let mut line_start = true;
        while i < b.len() {
            let start = i;
            if b[i].is_ascii_whitespace() {
                if matches!(b[i], b'\r' | b'\n') {
                    line_start = true;
                }
                i += 1;
                continue;
            }
            let input = &b[i..];
            let (kind, end) = if line_start
                && input
                    .get(..9)
                    .is_some_and(|w| w.eq_ignore_ascii_case(b"delimiter"))
                && input.get(9).is_none_or(|&next| !word(next))
            {
                if doc.tokens[first_token..]
                    .iter()
                    .any(|t| t.kind != Kind::Comment)
                {
                    return Err(Error::Delimiter);
                }
                let end = line_end(b, i)?;
                let rest = &text[i + 9..end];
                if !rest.starts_with([' ', '\t']) {
                    return Err(Error::Delimiter);
                }
                delimiter = rest.trim_matches([' ', '\t']);
                if !matches!(delimiter, ";" | "$$" | "//") {
                    return Err(Error::Delimiter);
                }
                (Kind::Directive, end)
            } else if input.starts_with(delimiter.as_bytes()) {
                doc.finish(first_byte..i, first_token, i + delimiter.len(), delimiter)?;
                (Kind::End, i + delimiter.len())
            } else if b[i] == b'#'
                || input.starts_with(b"--")
                    && input
                        .get(2)
                        .is_none_or(|c| c.is_ascii_whitespace() || c.is_ascii_control())
            {
                (Kind::Comment, line_end(b, i)?)
            } else if input.starts_with(b"/*") {
                if matches!(input.get(2), Some(b'!' | b'+'))
                    || input
                        .get(2..4)
                        .is_some_and(|s| s.eq_ignore_ascii_case(b"M!"))
                {
                    return Err(Error::ClientCommand);
                }
                let end = text[i + 2..].find("*/").ok_or(Error::Boundary)? + i + 2;
                if text[i + 2..end].contains("/*") {
                    return Err(Error::Boundary);
                }
                (Kind::Comment, end + 2)
            } else if matches!(b[i], b'\'' | b'"' | b'\x60') {
                let ident = b[i] == b'\x60' || (b[i] == b'"' && mode.ansi_quotes);
                let end = quote_end(b, i, !ident && !mode.no_backslash_escapes)?;
                (
                    if ident {
                        Kind::Identifier
                    } else {
                        Kind::Literal
                    },
                    end,
                )
            } else if word(b[i]) {
                let mut end = i + 1;
                while b.get(end).is_some_and(|&c| word(c))
                    && !b[end..].starts_with(delimiter.as_bytes())
                {
                    end += 1;
                }
                // Later MySQL versions reserve dollar-quoted text in some contexts.
                if b[i] == b'$' && b[i + 1..end].contains(&b'$') {
                    return Err(Error::Boundary);
                }
                (Kind::Word, end)
            } else if b[i] == b'\\' {
                return Err(Error::ClientCommand);
            } else {
                (Kind::Symbol, i + symbol_len(input))
            };
            doc.tokens.push(Token {
                kind,
                span: start..end,
            });
            if doc.tokens.len() > 32_768 {
                return Err(Error::TooComplex);
            }
            if matches!(kind, Kind::Directive | Kind::End) {
                first_byte = end;
                first_token = doc.tokens.len();
            }
            i = end;
            line_start = false;
        }
        doc.finish(first_byte..text.len(), first_token, text.len(), delimiter)?;
        Ok(doc)
    }

    fn finish(
        &mut self,
        dispatch: Range<usize>,
        first: usize,
        through: usize,
        delimiter: &str,
    ) -> Result<(), Error> {
        let sql: Vec<_> = self.tokens[first..]
            .iter()
            .filter(|t| t.kind != Kind::Comment)
            .collect();
        let (Some(head), Some(tail)) = (sql.first(), sql.last()) else {
            return Ok(());
        };
        let written = |t: &Token| &self.text[t.span.clone()];
        let text: Vec<_> = sql.iter().map(|t| written(t)).collect();
        validate_unit(&sql, &text, delimiter)?;
        if self.units.len() == MAX_STATEMENTS {
            return Err(Error::TooManyStatements);
        }
        self.units.push(Unit {
            dispatch,
            core: head.span.start..tail.span.end,
            through,
        });
        Ok(())
    }

    fn safe_cut(&self, at: usize) -> bool {
        let i = self.tokens.partition_point(|t| t.span.end <= at);
        self.tokens.get(i).is_none_or(|t| at <= t.span.start)
    }
}

fn one_of(value: &str, words: &[&str]) -> bool {
    words.iter().any(|w| value.eq_ignore_ascii_case(w))
}

fn validate_unit(tokens: &[&Token], parts: &[&str], delimiter: &str) -> Result<(), Error> {
    let head = parts[0];
    if head.eq_ignore_ascii_case("USE")
        || head.eq_ignore_ascii_case("RESET")
            && parts
                .get(1)
                .is_some_and(|w| w.eq_ignore_ascii_case("CONNECTION"))
    {
        return Err(Error::SessionSetting);
    }
    if head.eq_ignore_ascii_case("SET") {
        for (i, &raw) in parts.iter().enumerate().skip(1) {
            let name = if tokens[i].kind == Kind::Identifier {
                &raw[1..raw.len() - 1]
            } else {
                raw
            };
            let assigned = parts
                .get(i + 1)
                .is_some_and(|next| matches!(*next, "=" | ":="));
            if (i == 1
                && (one_of(name, &["NAMES", "CHARSET"])
                    || name.eq_ignore_ascii_case("CHARACTER")
                        && parts
                            .get(i + 1)
                            .is_some_and(|w| w.eq_ignore_ascii_case("SET"))))
                || assigned
                    && parts[i - 1] != "@"
                    && one_of(
                        name,
                        &[
                            "SQL_MODE",
                            "COLLATION_CONNECTION",
                            "CHARACTER_SET_CLIENT",
                            "CHARACTER_SET_CONNECTION",
                            "CHARACTER_SET_RESULTS",
                            "CHARACTER_SET_COLLATIONS",
                        ],
                    )
            {
                return Err(Error::SessionSetting);
            }
        }
    }
    if one_of(
        head,
        &[
            "DELIMITER",
            "SOURCE",
            "CHARSET",
            "CONNECT",
            "EDIT",
            "EGO",
            "EXIT",
            "GO",
            "NOPAGER",
            "NOTEE",
            "NOWARNING",
            "PAGER",
            "PRINT",
            "PROMPT",
            "QUIT",
            "REHASH",
            "STATUS",
            "SYSTEM",
            "TEE",
            "WARNINGS",
            "CLEAR",
        ],
    ) || head.eq_ignore_ascii_case("LOAD")
        && parts
            .iter()
            .take(4)
            .any(|w| w.eq_ignore_ascii_case("LOCAL"))
    {
        return Err(Error::ClientCommand);
    }
    let maybe_labeled = if parts.get(1) == Some(&":") {
        &parts[2..]
    } else {
        parts
    };
    let block = maybe_labeled.first().is_some_and(|w| {
        one_of(w, &["IF", "CASE", "LOOP", "FOR", "REPEAT", "WHILE"])
            || w.eq_ignore_ascii_case("BEGIN")
                && !(maybe_labeled.len() == 1
                    || maybe_labeled.len() == 2 && maybe_labeled[1].eq_ignore_ascii_case("WORK"))
    });
    let routine = one_of(head, &["CREATE", "ALTER"])
        && parts
            .iter()
            .skip(1)
            .take_while(|w| !one_of(w, &["TABLE", "VIEW", "INDEX", "DATABASE", "SCHEMA"]))
            .any(|w| one_of(w, &["PROCEDURE", "FUNCTION", "TRIGGER", "EVENT", "PACKAGE"]));
    if delimiter == ";" && (block || routine) {
        return Err(Error::Compound);
    }
    if delimiter != ";" && !block && !routine && parts[..parts.len() - 1].contains(&";") {
        return Err(Error::Compound);
    }
    Ok(())
}

// The UTF-16 ranges from Monaco and Rust byte ranges refer to the same immutable draft.
struct Offsets(Vec<(usize, u32, u32)>);

impl Offsets {
    fn new(sql: &str) -> Self {
        let mut marks = vec![(0, 0, 1)];
        let (mut units, mut line) = (0, 1);
        for (i, c) in sql.char_indices() {
            units += c.len_utf16() as u32;
            let next = i + c.len_utf8();
            let newline = c == '\n' || c == '\r' && sql.as_bytes().get(next) != Some(&b'\n');
            if newline {
                line += 1;
            }
            if newline || !c.is_ascii() {
                marks.push((next, units, line));
            }
        }
        Self(marks)
    }

    fn byte(&self, sql: &str, unit: u32) -> Result<usize, Error> {
        let (start, base, _) = self.0[self.0.partition_point(|m| m.1 <= unit) - 1];
        let byte = start
            .checked_add((unit - base) as usize)
            .ok_or(Error::InvalidRange)?;
        sql.is_char_boundary(byte)
            .then_some(byte)
            .ok_or(Error::InvalidRange)
    }

    fn at(&self, byte: usize) -> (u32, u32) {
        let (start, units, line) = self.0[self.0.partition_point(|m| m.0 <= byte) - 1];
        (units + (byte - start) as u32, line)
    }
}

pub fn plan(
    source: &str,
    start: u32,
    end: u32,
    scope: Scope,
    mode: &str,
) -> Result<Vec<Statement>, Error> {
    let doc = Document::parse(source, Mode::parse(mode)?)?;
    let offsets = Offsets::new(source);
    if start > end {
        return Err(Error::InvalidRange);
    }
    let range = offsets.byte(source, start)?..offsets.byte(source, end)?;
    let selection =
        match scope {
            Scope::All => 0..source.len(),
            Scope::Statement => {
                let caret = range.end;
                if doc.tokens.iter().any(|t| {
                    t.kind == Kind::Directive && (t.span.start..=t.span.end).contains(&caret)
                }) {
                    return Err(Error::Empty);
                }
                let unit = doc
                    .units
                    .iter()
                    .find(|u| caret < u.through)
                    .or_else(|| doc.units.last())
                    .ok_or(Error::Empty)?;
                if doc.tokens.iter().any(|t| {
                    t.kind == Kind::Directive && t.span.start >= unit.through && t.span.end <= caret
                }) {
                    return Err(Error::Empty);
                }
                unit.dispatch.clone()
            }
            Scope::Selection => {
                if range.is_empty() {
                    return Err(Error::Empty);
                }
                if !doc.safe_cut(range.start) || !doc.safe_cut(range.end) {
                    return Err(Error::IncompleteSelection);
                }
                range
            }
        };
    let snapshot: Arc<str> = Arc::from(source);
    let mut result = Vec::new();
    for unit in &doc.units {
        if unit.core.end <= selection.start || unit.core.start >= selection.end {
            continue;
        }
        if unit.core.start < selection.start || unit.core.end > selection.end {
            return Err(Error::IncompleteSelection);
        }
        let dispatch =
            unit.dispatch.start.max(selection.start)..unit.dispatch.end.min(selection.end);
        result.push(Statement {
            bytes: dispatch.clone(),
            from: offsets.at(dispatch.start).0,
            to: offsets.at(dispatch.end).0,
            start_line: offsets.at(unit.core.start).1,
            end_line: offsets.at(unit.core.end - 1).1,
            source: Arc::clone(&snapshot),
            dispatch,
            bindings: None,
            estimate: None,
        });
    }
    if result.is_empty() {
        Err(Error::Empty)
    } else {
        Ok(result)
    }
}

/// Bounded UTF-16 coordinates for passive editor navigation. Execution and
/// formatting still validate their explicit ranges on the native side.
pub fn outline(source: &str, mode: &str) -> Result<MysqlEditorOutline, Error> {
    let doc = Document::parse(source, Mode::parse(mode)?)?;
    let offsets = Offsets::new(source);
    Ok(MysqlEditorOutline {
        entries: doc
            .units
            .iter()
            .map(|unit| MysqlEditorOutlineEntry {
                range: EditorRange {
                    from: offsets.at(unit.dispatch.start).0,
                    to: offsets.at(unit.dispatch.end).0,
                    start_line: offsets.at(unit.core.start).1,
                    end_line: offsets.at(unit.core.end - 1).1,
                },
                core_from: offsets.at(unit.core.start).0,
                core_to: offsets.at(unit.core.end).0,
                through: offsets.at(unit.through).0,
            })
            .collect(),
        directives: doc
            .tokens
            .iter()
            .filter(|token| token.kind == Kind::Directive)
            .map(|token| [offsets.at(token.span.start).0, offsets.at(token.span.end).0])
            .collect(),
    })
}

// Use only common reserved clauses. Following a dot even a reserved word names an
// identifier. Names following @ (including a quoted account), labels, and aliases
// also keep their originally authored case.
fn keyword(text: &str) -> bool {
    one_of(
        text,
        &[
            "SELECT", "FROM", "WHERE", "ORDER", "BY", "LIMIT", "GROUP", "HAVING", "DISTINCT",
            "ALL", "AS", "AND", "OR", "NOT", "NULL", "IS", "IN", "LIKE", "BETWEEN", "ASC", "DESC",
            "JOIN", "INNER", "LEFT", "RIGHT", "OUTER", "CROSS", "ON", "USING", "UNION", "CASE",
            "WHEN", "THEN", "ELSE", "END", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE",
            "WITH", "EXISTS", "FOR",
        ],
    )
}

fn number_like(text: &str) -> bool {
    text.as_bytes().first().is_some_and(u8::is_ascii_digit)
}

fn protected_gap(tokens: &[Token], source: &str, right: usize) -> bool {
    let (left, right) = (&tokens[right - 1], &tokens[right]);
    let a = &source[left.span.clone()];
    let b = &source[right.span.clone()];
    if matches!(a, "." | "@" | "@@" | ":") || matches!(b, "." | "@" | "@@" | ":") {
        return true;
    }
    // Built-in functions can depend on the lack of whitespace before '('.
    // Character set introducers and hex, bit or national literals also depend on adjacency.
    if b == "(" && matches!(left.kind, Kind::Word | Kind::Identifier) {
        return !one_of(
            a,
            &[
                "IN", "WHERE", "AND", "OR", "NOT", "EXISTS", "FROM", "SELECT", "HAVING", "VALUES",
                "ON",
            ],
        ) || tokens[..tokens.partition_point(|t| t.span.end <= left.span.start)]
            .iter()
            .rev()
            .find(|t| t.kind != Kind::Comment)
            .is_some_and(|t| matches!(&source[t.span.clone()], "." | "@" | "@@"));
    }
    if right.kind == Kind::Literal
        && left.kind == Kind::Word
        && (a.starts_with('_') || one_of(a, &["X", "B", "N"]))
    {
        return true;
    }
    // Exponent signs are part of a number only without separating whitespace.
    if number_like(a) && a.ends_with(['E', 'e']) && matches!(b, "+" | "-") {
        return true;
    }
    if matches!(a, "+" | "-") && number_like(b) {
        let prior = tokens
            .partition_point(|t| t.span.end <= left.span.start)
            .checked_sub(1);
        return prior.is_some_and(|i| {
            let before = &source[tokens[i].span.clone()];
            number_like(before) && before.ends_with(['E', 'e'])
        });
    }
    false
}

/// Verify the complete original and proposed documents. Retokenizing both sides
/// includes comments, delimiter directives, original quote spellings and token joins.
pub fn validate_format(original: &str, formatted: &str, mode: &str) -> Result<(), Error> {
    let flags = Mode::parse(mode)?;
    let old = Document::parse(original, flags)?;
    let new = Document::parse(formatted, flags)?;
    if old.units.is_empty() {
        return Err(Error::Empty);
    }
    if old.tokens.len() != new.tokens.len() || old.units.len() != new.units.len() {
        return Err(Error::FormatChanged);
    }
    let mut previous_sql = "";
    for (i, (left, right)) in old.tokens.iter().zip(&new.tokens).enumerate() {
        let a = &original[left.span.clone()];
        let b = &formatted[right.span.clone()];
        if left.kind != right.kind {
            return Err(Error::FormatChanged);
        }
        if a != b {
            let in_name = matches!(previous_sql, "." | "@" | "@@" | ":")
                || one_of(
                    previous_sql,
                    &[
                        "AS", "FROM", "JOIN", "INTO", "TABLE", "DATABASE", "SCHEMA", "COLLATE",
                        "UPDATE",
                    ],
                );
            if left.kind != Kind::Word || in_name || !a.eq_ignore_ascii_case(b) || !keyword(a) {
                return Err(Error::FormatChanged);
            }
        }
        if i > 0
            && protected_gap(&old.tokens, original, i)
            && (old.tokens[i - 1].span.end == left.span.start)
                != (new.tokens[i - 1].span.end == right.span.start)
        {
            return Err(Error::FormatChanged);
        }
        if left.kind != Kind::Comment {
            previous_sql = a;
        }
    }
    Ok(())
}

/// Only these compiled transaction controls can bypass server-side prepare.
/// Ignore ordinary comments and one optional trailing semicolon. Never return authored SQL.
pub fn transaction_control(sql: &str, mode: &str) -> Option<&'static str> {
    let doc = Document::parse(sql, Mode::parse(mode).ok()?).ok()?;
    let mut words = doc
        .tokens
        .iter()
        .filter(|t| t.kind != Kind::Comment)
        .collect::<Vec<_>>();
    if words.last().is_some_and(|t| t.kind == Kind::End) {
        words.pop();
    }
    if words.iter().any(|t| t.kind != Kind::Word) {
        return None;
    }
    match words.as_slice() {
        [one] => ["BEGIN", "COMMIT", "ROLLBACK"]
            .into_iter()
            .find(|w| sql[one.span.clone()].eq_ignore_ascii_case(w)),
        [start, tx]
            if sql[start.span.clone()].eq_ignore_ascii_case("START")
                && sql[tx.span.clone()].eq_ignore_ascii_case("TRANSACTION") =>
        {
            Some("START TRANSACTION")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(sql: &str, mode: &str) -> Result<Vec<String>, Error> {
        Ok(plan(sql, 0, 0, Scope::All, mode)?
            .into_iter()
            .map(|s| s.sql().trim().to_owned())
            .collect())
    }
    fn units(s: &str) -> u32 {
        s.encode_utf16().count() as u32
    }

    #[test]
    fn defaults_quotes_comments_and_custom_delimiters() {
        let sql = "DELIMITER $$\r\n# keep ; $$\r\nSELECT 'semi;''x' AS \x60a$$\x60$$\r\nDELIMITER //\nSELECT \"a\\\"//b\" /* // */ //\nDELIMITER ;\nSELECT 1--2; -- space ; terminator\nSELECT 3;";
        let result = all(sql,"ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION").unwrap();
        assert_eq!(
            result,
            [
                "# keep ; $$\r\nSELECT 'semi;''x' AS \x60a$$\x60",
                "SELECT \"a\\\"//b\" /* // */",
                "SELECT 1--2",
                "-- space ; terminator\nSELECT 3"
            ]
        );
        assert!(all("SELECT 'a\\'; next'; SELECT 2", "").is_ok());
        assert_eq!(
            all("SELECT 'a\\'; next'; SELECT 2", "NO_BACKSLASH_ESCAPES"),
            Err(Error::Boundary)
        );
        assert!(all("SELECT \"column\\\"; SELECT 2", "ANSI_QUOTES").is_ok());
        assert_eq!(
            all("SELECT \"column\\\"; SELECT 2", ""),
            Err(Error::Boundary)
        );
        assert_eq!(
            all("SELECT \x60a\x60\x60;\x60, 'x', \"a\"\"b\"; SELECT 2", "")
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn current_selection_and_utf16_target_the_immutable_source() {
        let source = "DELIMITER $$\r\nSELECT '🌍'$$\r\n SELECT 2$$\r\nDELIMITER ;\nSELECT 3;";
        let first = units(source.split("SELECT").next().unwrap());
        let second = units(&source[..source.find("SELECT 2").unwrap()]);
        let second_end = second + units("SELECT 2");
        let planned = plan(source, first, second_end, Scope::Selection, "").unwrap();
        assert_eq!(
            planned.iter().map(|s| s.sql().trim()).collect::<Vec<_>>(),
            ["SELECT '🌍'", "SELECT 2"]
        );
        assert_eq!(
            (
                planned[0].start_line,
                planned[0].end_line,
                planned[1].start_line
            ),
            (2, 2, 3)
        );
        for s in &planned {
            assert_eq!(&source[s.bytes.clone()], s.sql());
            assert_eq!(
                (s.from, s.to),
                (
                    units(&source[..s.bytes.start]),
                    units(&source[..s.bytes.end])
                )
            );
        }
        assert_eq!(
            plan(source, first, second_end, Scope::Statement, "").unwrap()[0]
                .sql()
                .trim(),
            "SELECT 2"
        );
        assert_eq!(
            plan(source, second, second + 6, Scope::Selection, "").unwrap_err(),
            Error::IncompleteSelection
        );
        assert_eq!(
            plan(
                source,
                first,
                first + units("SELECT '🌍'") + 1,
                Scope::Selection,
                ""
            )
            .unwrap_err(),
            Error::IncompleteSelection
        );
        assert_eq!(
            plan(source, first + 9, first + 9, Scope::Statement, "").unwrap_err(),
            Error::InvalidRange
        );
        assert_eq!(
            plan(source, 0, 0, Scope::Statement, "").unwrap_err(),
            Error::Empty
        );
        assert_eq!(
            plan(source, 17, 16, Scope::All, "").unwrap_err(),
            Error::InvalidRange
        );
        assert_eq!(
            plan(
                "SELECT 1; /*private*/ SELECT 2",
                13,
                30,
                Scope::Selection,
                ""
            )
            .unwrap_err(),
            Error::IncompleteSelection
        );
        assert_eq!(all("-- trivia only\n# end", ""), Err(Error::Empty));
    }

    #[test]
    fn routines_are_single_submissions_and_partial_bodies_never_dispatch() {
        let body = "CREATE DEFINER = CURRENT_USER PROCEDURE p() BEGIN SELECT 1; SELECT 'x;'; END";
        let script = format!("DELIMITER //\n{body}//\nDELIMITER ;\nSELECT 3;");
        assert_eq!(all(&script, "").unwrap(), [body, "SELECT 3"]);
        let mid = units(&script[..script.find("SELECT 1").unwrap()]);
        assert_eq!(
            plan(&script, mid, mid + 8, Scope::Selection, "").unwrap_err(),
            Error::IncompleteSelection
        );
        assert_eq!(
            plan(body, mid - 14, mid - 14, Scope::Statement, "").unwrap_err(),
            Error::Compound
        );
        assert_eq!(
            all("DELIMITER //\nSELECT 1; SELECT 2//", ""),
            Err(Error::Compound)
        );
        assert_eq!(
            all("begin; select 1; rollback;", "").unwrap(),
            ["begin", "select 1", "rollback"]
        );
        assert_eq!(
            all("my_block: BEGIN NOT ATOMIC SELECT 1; SELECT 2; END;", ""),
            Err(Error::Compound)
        );
    }

    #[test]
    fn unsupported_syntax_and_settings_fail_before_any_dispatch() {
        for sql in [
            "SELECT 1; /*!80000 SELECT 2 */",
            "/*M! SELECT 2 */",
            "SELECT /*+ index(t) */ 2",
            "SOURCE local.sql",
            "SELECT 1\\G",
            "LOAD DATA LOCAL INFILE 'a' INTO TABLE t",
        ] {
            assert_eq!(all(sql, ""), Err(Error::ClientCommand), "{sql}");
        }
        for sql in [
            "DELIMITER ||\nSELECT 2||",
            "DELIMITER // -- rest\nSELECT 1//",
            "SELECT 1\nDELIMITER $$",
            "DELIMITER\nSELECT 2",
        ] {
            assert_eq!(all(sql, ""), Err(Error::Delimiter), "{sql}");
        }
        for sql in [
            "SELECT /* nested /* x */ ; */ 1",
            "SELECT 'unfinished",
            "SELECT 1\0; SELECT 2",
            "SELECT 1 -- comment\rSELECT 2",
            "SELECT $tag$; SELECT 2; $tag$",
        ] {
            assert_eq!(all(sql, ""), Err(Error::Boundary), "{sql:?}");
        }
        for sql in [
            "USE other",
            "SET @v=1, @@session.sql_mode='ANSI_QUOTES'",
            "SET SESSION \x60character_set_client\x60='latin1'",
            "SET NAMES utf8",
            "SET CHARACTER SET utf8mb4",
            "SET STATEMENT sql_mode='' FOR SELECT 1",
            "RESET CONNECTION",
        ] {
            assert_eq!(all(sql, ""), Err(Error::SessionSetting), "{sql}");
        }
        assert!(
            all(
                "SET @sql_mode=@@session.sql_mode; SET autocommit=0; SELECT 'USE other'",
                ""
            )
            .is_ok()
        );
        assert!(validate_mode("STRICT_TRANS_TABLES,ERROR_FOR_DIVISION_BY_ZERO,NO_AUTO_CREATE_USER,NO_ENGINE_SUBSTITUTION").is_ok());
        for mode in ["MSSQL", "ORACLE", "UNKNOWN_MODE", "ANSI_QUOTES,"] {
            assert_eq!(validate_mode(mode), Err(Error::Mode));
        }
    }

    #[test]
    fn formatting_preserves_lexical_semantics_and_spelling() {
        let q = "select a,b from t where a=1 and b in(1,2);";
        assert!(
            validate_format(
                q,
                "SELECT a,\n  b\nFROM t\nWHERE a = 1 AND b IN (1, 2);",
                ""
            )
            .is_ok()
        );
        for (a, b) in [
            ("select x from t", "SELECT X FROM t"),
            ("select t.select from t", "SELECT t.SELECT FROM t"),
            ("select @select", "SELECT @SELECT"),
            ("select _utf8mb4'x'", "SELECT _utf8mb4 'x'"),
            ("select COUNT(*)", "SELECT COUNT (*)"),
            ("select X'0F'", "SELECT X '0F'"),
            ("select 1e-2", "SELECT 1e -2"),
            ("select 1e-2", "SELECT 1e- 2"),
            ("select 1.25", "SELECT 1 .25"),
            ("select 1 << 2", "SELECT 1 < < 2"),
            ("select 'a  b'", "SELECT 'a b'"),
            ("select \x60a  b\x60", "SELECT \x60a b\x60"),
            ("select 1 /* keep */ +2", "SELECT 1 + /* keep */ 2"),
            ("select 1 # keep\n+2", "SELECT 1 # keep +2"),
            ("select 1;select 2", "SELECT 1 SELECT 2"),
            ("select 1 from t", "select 1 from T"),
        ] {
            assert!(validate_format(a, b, "").is_err(), "{a} -> {b}");
        }
    }

    #[test]
    fn resource_bounds_apply_to_the_document_and_formatter() {
        let max = "SELECT 1;".repeat(MAX_STATEMENTS);
        assert_eq!(all(&max, "").unwrap().len(), MAX_STATEMENTS);
        assert_eq!(all(&(max + "SELECT 1;"), ""), Err(Error::TooManyStatements));
        assert_eq!(
            all(&" ".repeat(MAX_SQL_BYTES + 1), ""),
            Err(Error::TooLarge)
        );
        assert_eq!(
            validate_format("SELECT 1", &" ".repeat(MAX_SQL_BYTES + 1), ""),
            Err(Error::TooLarge)
        );
        assert_eq!(all(&",".repeat(32_769), ""), Err(Error::TooComplex));
        assert_eq!(
            plan("SELECT 1", u32::MAX, u32::MAX, Scope::Statement, "").unwrap_err(),
            Error::InvalidRange
        );
    }

    #[test]
    fn transaction_constants_require_one_complete_control() {
        for (sql, word) in [
            ("/* safe */ bEgIn # trailing", "BEGIN"),
            ("-- a\r\nCOMmit; /* b */", "COMMIT"),
            ("START /* note */ TRANsaction;", "START TRANSACTION"),
            ("Rollback", "ROLLBACK"),
        ] {
            assert_eq!(transaction_control(sql, ""), Some(word));
        }
        for sql in [
            "'COMMIT'",
            "\x60COMMIT\x60",
            "COMMIT AND CHAIN",
            "ROLLBACK TO s",
            "-- COMMIT",
            "COMMIT;;",
            "BEGIN; COMMIT",
            "SELECT 'ROLLBACK'",
            "/**/ COMMIT /*! WORK */",
            "DELIMITER $$\nCOMMIT$$",
            "BEGIN WORK",
            "START TRANSACTION READ ONLY",
        ] {
            assert_eq!(transaction_control(sql, ""), None, "{sql}");
        }
    }
}
