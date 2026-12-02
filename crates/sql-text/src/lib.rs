//! Source-preserving PostgreSQL editor operations.
//!
//! The native caller checks the live dialect before each dispatch. Planning never
//! connects to a database. Every returned statement holds the same immutable draft.

mod estimate;
mod format;
mod history;
pub mod mysql;
mod parameters;
mod source;

use std::collections::HashSet;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use parameters::Bindings;
use pgtk_sql::TokenKind;
use pgtk_sql::ast::Statement as Ast;
use pgtk_sql::ast::utility::copy::{CopyBody, CopyFileName, CopyTarget};
use pgtk_sql::document::{RecoveredItem, parse_sql, parse_sql_recovering};
use source::Source;

pub use estimate::plan_estimate;
pub use format::validate_format;
pub use history::{MAX_HISTORY_TEMPLATE_BYTES, history_template};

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
    #[error("The selected SQL exceeds the limit of 128 distinct parameter keys.")]
    TooManyParameters,
    #[error(
        "Use a 1–63 byte ASCII parameter name or a positional key from $1 to $65535 without leading zeroes."
    )]
    ParameterKey,
    #[error("The editor range is outside the draft or splits a Unicode character.")]
    InvalidRange,
    #[error("There is no SQL statement at this location.")]
    Empty,
    #[error("Select complete PostgreSQL statements, including all of their clauses.")]
    IncompleteSelection,
    #[error("The SQL is incomplete or invalid for the supported PostgreSQL grammar.")]
    Syntax,
    #[error("This editor cannot run psql commands or a COPY data stream.")]
    ClientScript,
    #[error("This command can change the SQL parsing settings required by the editor.")]
    LexicalSetting,
    #[error("The editor requires PostgreSQL 15 through 18, UTF8 and standard-conforming strings.")]
    Dialect,
    #[error("This statement requires a newer PostgreSQL server.")]
    NewerSyntax,
    #[error("Formatting would change SQL tokens, comments, or statement boundaries.")]
    FormatChanged,
    #[error(
        "Choose one complete SELECT, VALUES, WITH, INSERT, UPDATE, DELETE or MERGE statement to estimate."
    )]
    EstimateScope,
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
    bindings: Option<Arc<Bindings>>,
    estimate: Option<Arc<str>>,
}

/// A written bind key in the immutable draft. The optional cast is an authored
/// spelling without the leading double colon, independent of the server's type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParameterOccurrence {
    /// Zero-based position in the statement's ordered parameter list.
    pub index: usize,
    /// Half-open, document-relative UTF-16 range of the key, including its prefix.
    pub from: u32,
    pub to: u32,
    pub cast: Option<String>,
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
    /// Only a statement produced by `plan_estimate` carries this fixed native
    /// EXPLAIN command. Its original SQL and editor range remain available.
    pub fn estimate_sql(&self) -> Option<&str> {
        self.estimate.as_deref()
    }
    /// Dispatchable SQL with native parameter numbers dense within this statement.
    pub fn sql(&self) -> &str {
        self.bindings.as_ref().map_or_else(
            || self.source_sql(),
            |bindings| bindings.rewritten.text.as_str(),
        )
    }

    /// Unmodified source of this statement, including the selected trivia.
    pub fn source_sql(&self) -> &str {
        &self.source[self.dispatch.clone()]
    }

    /// Case-sensitive keys including their ':' or '$' prefix, in native bind order.
    pub fn parameters(&self) -> &[String] {
        self.bindings
            .as_ref()
            .map_or(&[], |bindings| bindings.keys.as_slice())
    }

    pub fn parameter_occurrences(&self) -> &[ParameterOccurrence] {
        self.bindings
            .as_ref()
            .map_or(&[], |bindings| bindings.occurrences.as_slice())
    }

    /// PostgreSQL's one-based character position, including one-past-end, to a
    /// document-relative editor offset. The server counts Unicode scalar values.
    pub fn error_offset(&self, position: u32) -> Option<u32> {
        let sql = self.sql();
        let byte = sql
            .char_indices()
            .map(|(at, _)| at)
            .chain(std::iter::once(sql.len()))
            .nth(position.checked_sub(1)? as usize)?;
        let original = self
            .bindings
            .as_ref()
            .map_or(byte, |bindings| bindings.rewritten.original_offset(byte));
        Some(
            self.source[..self.dispatch.start + original]
                .encode_utf16()
                .count() as u32,
        )
    }
}

/// The connection owner checks server-reported settings after each preceding
/// response, including when a function or transaction changed a setting indirectly.
pub fn validate_dialect(
    server_major: u32,
    standard_conforming_strings: bool,
    client_encoding: &str,
) -> Result<(), Error> {
    if (15..=18).contains(&server_major)
        && standard_conforming_strings
        && client_encoding.eq_ignore_ascii_case("UTF8")
    {
        Ok(())
    } else {
        Err(Error::Dialect)
    }
}

/// Plan source ranges and their native bind slots. A semicolon belongs to its preceding statement. Trivia
/// between statements belongs to the next, and trailing trivia to the last.
/// Check the grammar and token features against the session before sending any
/// statement in the submitted scope. Named parameters have already been rewritten.
pub fn validate_server_syntax(statements: &[Statement], major: u32) -> Result<(), Error> {
    use pgtk_sql::{MinimumVersion, TargetVersion, minimum_version::lexical_minimum_version_above};
    let target = match major {
        15 => TargetVersion::Pg15,
        16 => TargetVersion::Pg16,
        17 => TargetVersion::Pg17,
        18 => return Ok(()),
        _ => return Err(Error::Dialect),
    };
    for statement in statements {
        let sql = statement.sql();
        let parsed = parse_sql(sql).map_err(|_| Error::Syntax)?;
        if parsed
            .items()
            .any(|item| item.minimum_version_above(target).is_some())
            || lexical_minimum_version_above(pgtk_sql::lex(sql).tokens(), target).is_some()
        {
            return Err(Error::NewerSyntax);
        }
    }
    Ok(())
}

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
                source.check_parameter_tokens(&current.span)?;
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
    let mut scope_keys = HashSet::new();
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
        let dispatch = next..end;
        let bindings = Bindings::new(&source, &dispatch, &island.parameters)?;
        for site in &island.parameters {
            scope_keys.insert(&sql[site.clone()]);
            if scope_keys.len() > datastratum_core::MAX_EDITOR_BINDINGS {
                return Err(Error::TooManyParameters);
            }
        }
        statements.push(Statement {
            bytes: next..end,
            from: source.units_at(next),
            to: source.units_at(end),
            start_line: source.line_at(core.start),
            end_line: source.line_at(core.end - 1),
            source: Arc::clone(&snapshot),
            dispatch,
            bindings: bindings.map(Arc::new),
            estimate: None,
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
    parameters: Vec<Range<usize>>,
}

fn strict(source: &Source<'_>) -> Result<Vec<Island>, Error> {
    source.check_parameter_tokens(&(0..source.text.len()))?;
    let doc = match parse_sql(source.text) {
        Ok(doc) => doc,
        Err(_) if source.tokens.iter().any(|t| t.kind == TokenKind::COLON) => {
            let islands = recover(source)?;
            return if islands.iter().any(|i| i.rejected) {
                Err(Error::Syntax)
            } else {
                Ok(islands)
            };
        }
        Err(_) => return Err(Error::Syntax),
    };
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
    let named = if rejected {
        parameters::named_in_rejection(source, &span, tokens)
    } else {
        None
    };
    let rejected = rejected && named.is_none();
    // A malformed COPY header or unsupported psql interpolation can make a later
    // boundary unsafe. An invalid statement containing ordinary bind names is
    // simply a rejected sibling: its bound values could never change boundaries.
    if rejected
        && (tokens.first().is_some_and(|t| t.kind == TokenKind::COPY)
            || tokens.windows(2).any(|w| {
                w[0].kind == TokenKind::COLON
                    && w[0].span.end == w[1].span.start
                    && !source.text.as_bytes()[w[1].span.start].is_ascii_alphabetic()
                    && source.text.as_bytes()[w[1].span.start] != b'_'
            }))
    {
        return Err(Error::ClientScript);
    }
    if tokens.last().is_some_and(|t| t.kind == TokenKind::SEMI) {
        tokens = &tokens[..tokens.len() - 1];
    }
    let core = if ast.is_some() || named.is_some() {
        Some(
            tokens.first().ok_or(Error::Syntax)?.span.start
                ..tokens.last().ok_or(Error::Syntax)?.span.end,
        )
    } else {
        None
    };
    let parameters = match named {
        Some(sites) => sites,
        None if ast.is_some_and(parameters::allows_bindings) => {
            parameters::positional(tokens).collect()
        }
        None => Vec::new(),
    };
    let lexical_change = changes_dialect(source, tokens);
    Ok(Island {
        span,
        core,
        rejected,
        lexical_change,
        parameters,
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
    source.check_parameter_tokens(&range)?;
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
        for site in &mut i.parameters {
            *site = range.start + site.start..range.start + site.end;
        }
    }
    if !actual.iter().filter_map(|i| i.core.as_ref()).eq(&expected) {
        return Err(Error::IncompleteSelection);
    }
    Ok(actual)
}
