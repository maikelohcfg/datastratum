//! Source-preserving PostgreSQL 16 editor operations.
//!
//! The native caller checks the live dialect before each dispatch. Planning never
//! connects to a database. Every returned statement holds the same immutable draft.

mod format;
mod source;

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use pgtk_sql::TokenKind;
use pgtk_sql::ast::Statement as Ast;
use pgtk_sql::ast::utility::copy::{CopyBody, CopyFileName, CopyTarget};
use pgtk_sql::document::{RecoveredItem, parse_sql, parse_sql_recovering};
use source::Source;

pub use format::validate_format;

pub const MAX_SQL_BYTES: usize = 512 * 1024;
pub const MAX_STATEMENTS: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Statement,
    Selection,
    All,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("The SQL draft exceeds 512 KiB.")]
    TooLarge,
    #[error("The SQL draft is too complex for this editor.")]
    TooComplex,
    #[error("The SQL draft exceeds 128 statements.")]
    TooManyStatements,
    #[error("The editor range is outside the draft or splits a Unicode character.")]
    InvalidRange,
    #[error("There is no SQL statement at this location.")]
    Empty,
    #[error("Select complete PostgreSQL statements, including all of their clauses.")]
    IncompleteSelection,
    #[error("The SQL is incomplete or invalid for PostgreSQL 16.")]
    Syntax,
    #[error("This editor cannot run psql commands or a COPY data stream.")]
    ClientScript,
    #[error("This command can change the SQL parsing settings required by the editor.")]
    LexicalSetting,
    #[error("The editor requires PostgreSQL 16, UTF8 and standard-conforming strings.")]
    Dialect,
    #[error("Formatting would change SQL tokens, comments, or statement boundaries.")]
    FormatChanged,
}

#[derive(Clone)]
pub struct Statement {
    pub bytes: Range<usize>,
    /// Half-open UTF-16 offsets of the dispatched source, including its original trivia.
    pub from: u32,
    pub to: u32,
    /// One-based lines of the first and last significant SQL token.
    pub start_line: u32,
    pub end_line: u32,
    source: Arc<str>,
    dispatch: Range<usize>,
}

impl fmt::Debug for Statement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Statement")
            .field("bytes", &self.bytes)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("start_line", &self.start_line)
            .field("end_line", &self.end_line)
            .finish_non_exhaustive()
    }
}

impl Statement {
    pub fn sql(&self) -> &str {
        &self.source[self.dispatch.clone()]
    }

    /// PostgreSQL's one-based character position, including one-past-end, to a
    /// document-relative editor offset. The server counts Unicode scalar values.
    pub fn error_offset(&self, position: u32) -> Option<u32> {
        let mut chars = self.sql().chars();
        let mut units = self.source[..self.dispatch.start].encode_utf16().count() as u32;
        for _ in 0..position.checked_sub(1)? {
            units += chars.next()?.len_utf16() as u32;
        }
        Some(units)
    }
}

/// The connection owner checks server-reported settings after each preceding
/// response, including when a function or transaction changed a setting indirectly.
pub fn validate_dialect(
    server_major: u32,
    standard_conforming_strings: bool,
    client_encoding: &str,
) -> Result<(), Error> {
    if server_major == 16
        && standard_conforming_strings
        && client_encoding.eq_ignore_ascii_case("UTF8")
    {
        Ok(())
    } else {
        Err(Error::Dialect)
    }
}

/// Plan exact SQL slices. A semicolon belongs to its preceding statement. Trivia
/// between statements belongs to the next, and trailing trivia to the last.
pub fn plan(sql: &str, start: u32, end: u32, scope: Scope) -> Result<Vec<Statement>, Error> {
    let source = Source::new(sql)?;
    let selected = source.bytes(start, end)?;
    let (range, islands) = match scope {
        Scope::All => (0..sql.len(), strict(&source)?),
        Scope::Selection => {
            let whole = recover(&source)?;
            (selected.clone(), selection(&source, &whole, selected)?)
        }
        Scope::Statement => {
            let whole = recover(&source)?;
            let index = whole
                .partition_point(|i| i.span.end <= selected.start)
                .min(whole.len().saturating_sub(1));
            let current = whole.get(index).ok_or(Error::Empty)?;
            if current.rejected {
                return Err(Error::Syntax);
            }
            if current.core.is_none() {
                return Err(Error::Empty);
            }
            let start = index.checked_sub(1).map_or(0, |prev| whole[prev].span.end);
            let end = if index + 1 == whole.len() {
                sql.len()
            } else {
                current.span.end
            };
            let range = start..end;
            (range.clone(), selection(&source, &whole, range)?)
        }
    };
    let real: Vec<_> = islands.into_iter().filter(|i| i.core.is_some()).collect();
    if real.is_empty() {
        return Err(Error::Empty);
    }
    let snapshot: Arc<str> = Arc::from(sql);
    let mut next = range.start;
    let mut statements = Vec::with_capacity(real.len());
    for (index, island) in real.iter().enumerate() {
        if island.lexical_change {
            return Err(Error::LexicalSetting);
        }
        let core = island.core.as_ref().ok_or(Error::Syntax)?;
        let end = if index + 1 == real.len() {
            range.end
        } else {
            island.span.end
        };
        statements.push(Statement {
            bytes: next..end,
            from: source.units_at(next),
            to: source.units_at(end),
            start_line: source.line_at(core.start),
            end_line: source.line_at(core.end - 1),
            source: Arc::clone(&snapshot),
            dispatch: next..end,
        });
        next = end;
    }
    Ok(statements)
}

struct Island {
    span: Range<usize>,
    core: Option<Range<usize>>,
    rejected: bool,
    lexical_change: bool,
}

fn strict(source: &Source<'_>) -> Result<Vec<Island>, Error> {
    let doc = parse_sql(source.text).map_err(|_| Error::Syntax)?;
    let islands = doc
        .items()
        .filter(|i| i.ast().statement.is_some())
        .map(|i| {
            let span = i.source_bounds().ok_or(Error::Syntax)?.range();
            island(source, span, i.ast().statement.as_ref(), false)
        })
        .collect::<Result<Vec<_>, _>>()?;
    bounded(islands)
}

fn recover(source: &Source<'_>) -> Result<Vec<Island>, Error> {
    let doc = parse_sql_recovering(source.text).map_err(|_| Error::Syntax)?;
    let islands = doc
        .items()
        .map(|item| {
            let span = item.span().range();
            match item {
                RecoveredItem::Statement { parsed, .. } => {
                    island(source, span, parsed.ast().statement.as_ref(), false)
                }
                RecoveredItem::Rejected(_) => island(source, span, None, true),
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    bounded(islands)
}

fn bounded(islands: Vec<Island>) -> Result<Vec<Island>, Error> {
    if islands
        .iter()
        .filter(|i| i.rejected || i.core.is_some())
        .count()
        > MAX_STATEMENTS
    {
        Err(Error::TooManyStatements)
    } else {
        Ok(islands)
    }
}

fn island(
    source: &Source<'_>,
    span: Range<usize>,
    ast: Option<&Ast<'_>>,
    rejected: bool,
) -> Result<Island, Error> {
    let mut tokens = source.tokens_in(&span);
    if let Some(Ast::Copy(copy)) = ast {
        let target = match &copy.body {
            CopyBody::Query(q) => &q.file,
            CopyBody::Table(t) => t.file(),
            CopyBody::BinaryTable(t) => t.inner.file(),
        };
        if matches!(
            target,
            CopyFileName::Target(CopyTarget::Stdin | CopyTarget::Stdout)
        ) {
            return Err(Error::ClientScript);
        }
    }
    // A malformed COPY header cannot establish where its data ends. psql variable
    // expansion in rejected SQL can likewise change a later statement boundary.
    // A colon in a valid SQL array slice is ordinary PostgreSQL grammar.
    if rejected
        && (tokens.first().is_some_and(|t| t.kind == TokenKind::COPY)
            || tokens
                .windows(2)
                .any(|w| w[0].kind == TokenKind::COLON && w[0].span.end == w[1].span.start))
    {
        return Err(Error::ClientScript);
    }
    if tokens.last().is_some_and(|t| t.kind == TokenKind::SEMI) {
        tokens = &tokens[..tokens.len() - 1];
    }
    let core = match ast {
        Some(_) => Some(
            tokens.first().ok_or(Error::Syntax)?.span.start
                ..tokens.last().ok_or(Error::Syntax)?.span.end,
        ),
        None => None,
    };
    let lexical_change = changes_dialect(source, tokens);
    Ok(Island {
        span,
        core,
        rejected,
        lexical_change,
    })
}

fn changes_dialect(source: &Source<'_>, tokens: &[source::Token]) -> bool {
    let Some((head, rest)) = tokens.split_first() else {
        return false;
    };
    if head.kind == TokenKind::DISCARD {
        return rest.first().is_some_and(|t| t.kind == TokenKind::ALL);
    }
    if !matches!(head.kind, TokenKind::SET | TokenKind::RESET) {
        return false;
    }
    let mut words = rest
        .iter()
        .map(|t| source.text[t.span.clone()].trim_matches(['"', '\'']));
    let mut name = words.next().unwrap_or("");
    if name.eq_ignore_ascii_case("local") || name.eq_ignore_ascii_case("session") {
        name = words.next().unwrap_or("");
    }
    // A Unicode-escaped setting name can spell a protected parameter. Treat that
    // form conservatively. The live recheck covers functions and transaction ends.
    if name
        .as_bytes()
        .get(..2)
        .is_some_and(|v| v.eq_ignore_ascii_case(b"u&"))
    {
        return true;
    }
    if head.kind == TokenKind::RESET && name.eq_ignore_ascii_case("all") {
        return true;
    }
    let strings = name.eq_ignore_ascii_case("standard_conforming_strings");
    let encoding =
        name.eq_ignore_ascii_case("client_encoding") || name.eq_ignore_ascii_case("names");
    if !strings && !encoding && !name.eq_ignore_ascii_case("backslash_quote") {
        return false;
    }
    let value = words
        .find(|v| *v != "=" && !v.eq_ignore_ascii_case("to"))
        .unwrap_or("");
    !(strings
        && ["on", "true", "yes", "1"]
            .iter()
            .any(|v| value.eq_ignore_ascii_case(v))
        || encoding && value.eq_ignore_ascii_case("UTF8"))
}

fn selection(
    source: &Source<'_>,
    whole: &[Island],
    range: Range<usize>,
) -> Result<Vec<Island>, Error> {
    if range.is_empty() {
        return Err(Error::Empty);
    }
    if !source.safe_cut(range.start) || !source.safe_cut(range.end) {
        return Err(Error::IncompleteSelection);
    }
    let mut expected = Vec::new();
    for i in whole {
        if i.lexical_change && i.span.start < range.end {
            return Err(Error::LexicalSetting);
        }
        if i.rejected && i.span.start < range.end && i.span.end > range.start {
            return Err(Error::IncompleteSelection);
        }
        if let Some(core) = &i.core
            && core.start < range.end
            && core.end > range.start
        {
            if core.start < range.start || core.end > range.end {
                return Err(Error::IncompleteSelection);
            }
            expected.push(core.clone());
        }
    }
    let raw = Source::new(&source.text[range.clone()])?;
    let mut actual = strict(&raw).map_err(|e| {
        if e == Error::Syntax {
            Error::IncompleteSelection
        } else {
            e
        }
    })?;
    for i in &mut actual {
        i.span = range.start + i.span.start..range.start + i.span.end;
        if let Some(core) = &mut i.core {
            *core = range.start + core.start..range.start + core.end;
        }
    }
    if !actual.iter().filter_map(|i| i.core.as_ref()).eq(&expected) {
        return Err(Error::IncompleteSelection);
    }
    Ok(actual)
}
