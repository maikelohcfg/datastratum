//! Recognize external bind expressions only in PostgreSQL's query/DML grammar.
//! Native SQL wins wherever a colon can already be an array or SQL/JSON separator.

use std::collections::HashMap;
use std::fmt::Write;
use std::ops::Range;

use datastratum_core::MAX_EDITOR_BINDINGS;
use pgtk_sql::TokenKind as Kind;
use pgtk_sql::ast::Statement as Ast;
use pgtk_sql::document::{SqlParseError, parse_sql};

use crate::source::{Source, Token};
use crate::{Error, MAX_SQL_BYTES, ParameterOccurrence};

pub(super) fn allows_bindings(ast: &Ast<'_>) -> bool {
    matches!(
        ast,
        Ast::Query(_)
            | Ast::With(_)
            | Ast::Insert(_)
            | Ast::Update(_)
            | Ast::Delete(_)
            | Ast::Merge(_)
    )
}

pub(super) fn positional(tokens: &[Token]) -> impl Iterator<Item = Range<usize>> {
    tokens
        .iter()
        .filter(|t| t.kind == Kind::DollarNum)
        .map(|t| t.span.clone())
}

fn ascii_name(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A rejected original statement may contain authored `:name` expressions. Test
/// these with an inert native positional slot; the values never enter this parser.
/// The original PG framing is retained, and the replacement has to parse as
/// exactly one query/DML statement.
pub(super) fn named_in_rejection(
    source: &Source<'_>,
    span: &Range<usize>,
    tokens: &[Token],
) -> Option<Vec<Range<usize>>> {
    if !tokens.first().is_some_and(|t| {
        matches!(
            t.kind,
            Kind::SELECT
                | Kind::WITH
                | Kind::VALUES
                | Kind::TABLE
                | Kind::LPAREN
                | Kind::INSERT
                | Kind::UPDATE
                | Kind::DELETE
                | Kind::MERGE
        )
    }) {
        return None;
    }
    let mut candidates = named_candidates(source, tokens);
    if candidates.is_empty() {
        return None;
    }
    // Bound speculative parses of ambiguous delimiters even for a draft full of
    // malformed SQL. Parentheses around a named operand disambiguate it directly.
    let mut remaining_work = 65_536usize;
    loop {
        remaining_work = remaining_work.checked_sub(tokens.len())?;
        let probe = Rewritten::new(
            source.text,
            span,
            candidates.iter().filter(|c| c.bind).map(|c| (&c.span, 1)),
        );
        let error_offset = match parse_sql(&probe.text) {
            Ok(document) => {
                let mut statements = document
                    .items()
                    .filter_map(|item| item.ast().statement.as_ref());
                if !statements.next().is_some_and(allows_bindings) || statements.next().is_some() {
                    return None;
                }
                let mut sites: Vec<_> = candidates
                    .into_iter()
                    .filter(|c| c.bind)
                    .map(|c| c.span)
                    .collect();
                sites.extend(positional(tokens));
                sites.sort_unstable_by_key(|site| site.start);
                return Some(sites);
            }
            Err(SqlParseError::Rejected(rejection)) => {
                rejection.diagnostics().first()?.span().range().start
            }
            Err(SqlParseError::Fatal(_)) => return None,
        };
        // Inside a subscript or JSON constructor, leave a possible separator in
        // place unless PostgreSQL's grammar rejects that exact colon as an operand.
        let original = span.start + probe.original_offset(error_offset);
        let index = candidates
            .binary_search_by_key(&original, |c| c.span.start)
            .ok()?;
        if candidates[index].bind {
            return None;
        }
        candidates[index].bind = true;
    }
}

struct Candidate {
    span: Range<usize>,
    bind: bool,
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum Delimiter {
    Group,
    ArrayConstructor,
    Subscript,
    JsonObject,
}

fn named_candidates(source: &Source<'_>, tokens: &[Token]) -> Vec<Candidate> {
    let mut result = Vec::new();
    let mut nested = Vec::new();
    let mut previous = None;
    let mut before_previous = None;
    for (index, token) in tokens.iter().enumerate() {
        let enclosing = nested.last().copied();
        match token.kind {
            Kind::LPAREN => nested.push(
                if matches!(previous, Some(Kind::JSON_OBJECT | Kind::JSON_OBJECTAGG)) {
                    Delimiter::JsonObject
                } else {
                    Delimiter::Group
                },
            ),
            Kind::LBRACKET => {
                let nested_array = enclosing == Some(Delimiter::ArrayConstructor)
                    && matches!(previous, Some(Kind::LBRACKET | Kind::COMMA));
                // A qualified column can itself be named "array", including as
                // the unquoted keyword after a dot. Its brackets are subscripts.
                let array_keyword =
                    previous == Some(Kind::ARRAY) && before_previous != Some(Kind::DOT);
                nested.push(if array_keyword || nested_array {
                    Delimiter::ArrayConstructor
                } else {
                    Delimiter::Subscript
                });
            }
            Kind::RPAREN | Kind::RBRACKET => {
                nested.pop();
            }
            Kind::COLON => {
                if let Some(name) = tokens.get(index + 1)
                    && name.span.start == token.span.end
                    && ascii_name(&source.text[name.span.clone()])
                {
                    let native_separator = matches!(
                        enclosing,
                        Some(Delimiter::Subscript | Delimiter::JsonObject)
                    );
                    // Immediately after a native separator, only its operand
                    // can begin. Other possible separators stay with PostgreSQL.
                    let follows_separator = previous == Some(Kind::COLON);
                    let begins_json_argument = enclosing == Some(Delimiter::JsonObject)
                        && matches!(previous, Some(Kind::LPAREN | Kind::COMMA));
                    result.push(Candidate {
                        span: token.span.start..name.span.end,
                        bind: !native_separator || follows_separator || begins_json_argument,
                    });
                }
            }
            _ => {}
        }
        before_previous = previous;
        previous = Some(token.kind);
    }
    result
}

#[derive(Clone)]
pub(super) struct Bindings {
    pub keys: Vec<String>,
    pub occurrences: Vec<ParameterOccurrence>,
    pub rewritten: Rewritten,
}

impl Bindings {
    pub fn new(
        source: &Source<'_>,
        span: &Range<usize>,
        sites: &[Range<usize>],
    ) -> Result<Option<Self>, Error> {
        if sites.is_empty() {
            return Ok(None);
        }
        let mut slots = HashMap::new();
        let mut keys = Vec::new();
        let mut occurrences = Vec::with_capacity(sites.len());
        let mut replacements = Vec::with_capacity(sites.len());
        for site in sites {
            let key = &source.text[site.clone()];
            let slot = if let Some(&slot) = slots.get(key) {
                slot
            } else {
                validate_key(key)?;
                if keys.len() == MAX_EDITOR_BINDINGS {
                    return Err(Error::TooManyParameters);
                }
                keys.push(key.to_owned());
                slots.insert(key, keys.len());
                keys.len()
            };
            replacements.push((site, slot));
            occurrences.push(ParameterOccurrence {
                index: slot - 1,
                from: source.units_at(site.start),
                to: source.units_at(site.end),
                cast: cast_hint(source, site.end, span.end),
            });
        }
        let rewritten = Rewritten::new(source.text, span, replacements);
        if rewritten.text.len() > MAX_SQL_BYTES {
            return Err(Error::TooLarge);
        }
        Ok(Some(Self {
            keys,
            occurrences,
            rewritten,
        }))
    }
}

fn cast_hint(source: &Source<'_>, after_key: usize, statement_end: usize) -> Option<String> {
    let index = source.tokens.partition_point(|t| t.span.end <= after_key);
    let tokens = &source.tokens[index..];
    let [cast, name, ..] = tokens else {
        return None;
    };
    if cast.kind != Kind::COLONCOLON || name.span.end > statement_end {
        return None;
    }
    let spelling = &source.text[name.span.clone()];
    // The editor displays only a self-contained, unquoted type name. Checking a
    // short allowlist also bounds copies when the next token is a large literal.
    const TYPES: &[&str] = &[
        "bigint",
        "bool",
        "boolean",
        "bytea",
        "cidr",
        "date",
        "decimal",
        "float4",
        "float8",
        "inet",
        "int",
        "int2",
        "int4",
        "int8",
        "integer",
        "json",
        "jsonb",
        "money",
        "name",
        "numeric",
        "oid",
        "real",
        "smallint",
        "text",
        "time",
        "timestamp",
        "timestamptz",
        "timetz",
        "uuid",
        "varchar",
    ];
    if !TYPES
        .iter()
        .any(|known| spelling.eq_ignore_ascii_case(known))
    {
        return None;
    }
    if let Some(next) = tokens.get(2)
        && next.span.start < statement_end
        && matches!(
            next.kind,
            Kind::DOT
                | Kind::LPAREN
                | Kind::LBRACKET
                | Kind::ARRAY
                | Kind::WITH
                | Kind::WITHOUT
                | Kind::CHARACTER
        )
    {
        return None;
    }
    Some(spelling.to_owned())
}

fn validate_key(key: &str) -> Result<(), Error> {
    if let Some(name) = key.strip_prefix(':')
        && name.len() <= 63
        && ascii_name(name)
    {
        return Ok(());
    }
    if let Some(number) = key.strip_prefix('$')
        && !number.starts_with('0')
        && number.parse::<u16>().is_ok()
    {
        return Ok(());
    }
    Err(Error::ParameterKey)
}

#[derive(Clone)]
pub(super) struct Rewritten {
    pub text: String,
    edits: Vec<Edit>,
}

#[derive(Clone)]
struct Edit {
    original: Range<usize>,
    written: Range<usize>,
}

impl Rewritten {
    fn new<'a>(
        source: &str,
        span: &Range<usize>,
        replacements: impl IntoIterator<Item = (&'a Range<usize>, usize)>,
    ) -> Self {
        let mut text = String::with_capacity(span.len());
        let mut edits = Vec::new();
        let mut cursor = span.start;
        for (site, slot) in replacements {
            text.push_str(&source[cursor..site.start]);
            let start = text.len();
            // PostgreSQL permits '$' in unquoted identifiers. Keep the new
            // token distinct even for compact expressions such as SELECT:name.
            if source.as_bytes()[site.start] == b':'
                && site.start > span.start
                && source.as_bytes().get(site.start - 1).is_some_and(|b| {
                    b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$' || !b.is_ascii()
                })
            {
                text.push(' ');
            }
            write!(text, "${slot}").expect("writing to a String");
            edits.push(Edit {
                original: site.start - span.start..site.end - span.start,
                written: start..text.len(),
            });
            cursor = site.end;
        }
        text.push_str(&source[cursor..span.end]);
        Self { text, edits }
    }

    /// A server error inside a rewritten token points to the original authored
    /// key. Offsets after a token, including EOF, retain their exact source byte.
    pub fn original_offset(&self, byte: usize) -> usize {
        let next = self.edits.partition_point(|edit| edit.written.end <= byte);
        if self
            .edits
            .get(next)
            .is_some_and(|edit| edit.written.start <= byte)
        {
            return self.edits[next].original.start;
        }
        match next.checked_sub(1).and_then(|index| self.edits.get(index)) {
            Some(previous) => previous.original.end + (byte - previous.written.end),
            None => byte,
        }
    }
}
