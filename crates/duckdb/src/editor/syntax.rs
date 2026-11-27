//! Byte spans are only editor coordinates. DuckDB must independently extract
//! exactly one native statement from each retained span before it is accepted.
use super::{Failure, QueryError, Unit};
use crate::Engine;
use datastratum_core::{EditorRange, EditorScope};
use std::{ops::Range, sync::Arc};

pub(super) const MAX_SQL: usize = 128 * 1024;
const MAX_TOKENS: usize = 16_384;
const MAX_UNITS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Quoted,
    Comment,
    Separator,
    Symbol,
}
struct Token {
    kind: Kind,
    span: Range<usize>,
}
fn invalid() -> QueryError {
    QueryError::new(
        Failure::Invalid,
        "Complete the DuckDB statement, quoted text or comment.",
    )
}
fn at(bytes: &[u8], i: usize, pair: &[u8; 2]) -> bool {
    bytes.get(i..i + 2) == Some(pair)
}
fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c >= 128 || matches!(c, b'_' | b'$')
}
fn lex(sql: &str) -> Result<Vec<Token>, QueryError> {
    if sql.len() > MAX_SQL {
        return Err(QueryError::limit());
    }
    if sql.as_bytes().contains(&0) {
        return Err(invalid());
    }
    let b = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    let mut depth = 0usize;
    while i < b.len() {
        let start = i;
        let c = b[i];
        i += 1;
        if c.is_ascii_whitespace() {
            continue;
        }
        let kind = if at(b, start, b"--") {
            while i < b.len() && !matches!(b[i], b'\r' | b'\n') {
                i += 1;
            }
            Kind::Comment
        } else if at(b, start, b"/*") {
            i += 1;
            let mut nesting = 1;
            while i < b.len() && nesting > 0 {
                if at(b, i, b"/*") {
                    nesting += 1;
                    i += 2;
                } else if at(b, i, b"*/") {
                    nesting -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if nesting > 0 {
                return Err(invalid());
            }
            Kind::Comment
        } else if matches!(c, b'\'' | b'"')
            || (matches!(c, b'e' | b'E') && b.get(i) == Some(&b'\''))
        {
            let escaped = matches!(c, b'e' | b'E');
            let quote = if escaped {
                i += 1;
                b'\''
            } else {
                c
            };
            loop {
                if i >= b.len() {
                    return Err(invalid());
                }
                let next = b[i];
                i += 1;
                if escaped && next == b'\\' {
                    if i >= b.len() {
                        return Err(invalid());
                    }
                    i += 1;
                } else if next == quote {
                    if b.get(i) == Some(&quote) {
                        i += 1;
                    } else {
                        break;
                    }
                }
            }
            Kind::Quoted
        } else if c == b'$'
            && (b.get(i) == Some(&b'$')
                || b.get(i)
                    .is_some_and(|v| v.is_ascii_alphabetic() || *v == b'_'))
        {
            let end = b[i..]
                .iter()
                .take_while(|v| v.is_ascii_alphanumeric() || **v == b'_')
                .count()
                + i;
            if b.get(end) == Some(&b'$') {
                let tag = &sql[start..=end];
                i = end + 1;
                i += sql[i..].find(tag).ok_or_else(invalid)? + tag.len();
                Kind::Quoted
            } else {
                i = end;
                Kind::Word
            }
        } else if word(c) {
            while b.get(i).is_some_and(|v| word(*v)) {
                i += 1;
            }
            Kind::Word
        } else if c == b';' {
            Kind::Separator
        } else {
            if c == b'(' {
                depth += 1;
                if depth > 64 {
                    return Err(QueryError::limit());
                }
            } else if c == b')' {
                depth = depth.saturating_sub(1);
            }
            Kind::Symbol
        };
        if tokens.len() >= MAX_TOKENS {
            return Err(QueryError::limit());
        }
        tokens.push(Token {
            kind,
            span: start..i,
        });
    }
    Ok(tokens)
}
fn byte_offset(sql: &str, offset: u32) -> Result<usize, QueryError> {
    let mut units = 0;
    for (i, c) in sql.char_indices() {
        if units == offset {
            return Ok(i);
        }
        units += c.len_utf16() as u32;
        if units > offset {
            break;
        }
    }
    if units == offset {
        Ok(sql.len())
    } else {
        Err(QueryError::new(
            Failure::Invalid,
            "The selection is outside the draft or splits a character.",
        ))
    }
}
pub(super) fn plan(
    engine: &Engine,
    sql: &str,
    scope: EditorScope,
    from: u32,
    to: u32,
    owner: &Arc<()>,
) -> Result<Vec<Unit>, QueryError> {
    let tokens = lex(sql)?;
    let selected = byte_offset(sql, from)?..byte_offset(sql, to)?;
    if from > to {
        return Err(QueryError::new(
            Failure::Invalid,
            "Invalid editor selection.",
        ));
    }
    let mut spans = Vec::new();
    let mut core: Option<Range<usize>> = None;
    for token in &tokens {
        match token.kind {
            Kind::Comment => {}
            Kind::Separator => {
                if let Some(body) = core.take() {
                    spans.push((body, token.span.end));
                }
            }
            _ => {
                if let Some(body) = &mut core {
                    body.end = token.span.end;
                } else {
                    core = Some(token.span.clone());
                }
            }
        }
    }
    if let Some(body) = core {
        spans.push((body, sql.len()));
    }
    if spans.len() > MAX_UNITS {
        return Err(QueryError::limit());
    }
    if spans.is_empty() {
        return Err(QueryError::new(
            Failure::Invalid,
            "The draft has no DuckDB statement.",
        ));
    }
    let parse_error = || QueryError {
        kind: Failure::Invalid,
        message: "DuckDB could not parse the statement boundaries in this draft.".into(),
        native_type: Some("DUCKDB_ERROR_PARSER".into()),
    };
    if engine.statement_count(sql).map_err(|_| parse_error())? != spans.len() {
        return Err(parse_error());
    }
    let caret = spans
        .iter()
        .position(|(_, end)| selected.start < *end)
        .unwrap_or(spans.len() - 1);
    let mut units = Vec::new();
    let snapshot: Arc<str> = Arc::from(sql);
    let mut prior = 0;
    let mut utf16 = 0u32;
    let mut line = 1u32;
    for (index, (body, end)) in spans.into_iter().enumerate() {
        // Validate the original span, including comments up to its delimiter.
        if engine
            .statement_count(&sql[prior..end])
            .map_err(|_| parse_error())?
            != 1
        {
            return Err(parse_error());
        }
        let leading = &sql[prior..body.start];
        utf16 += leading.encode_utf16().count() as u32;
        line += leading.bytes().filter(|b| *b == b'\n').count() as u32;
        let start_line = line;
        let start_units = utf16;
        line += sql[body.clone()].bytes().filter(|b| *b == b'\n').count() as u32;
        let end_line = line;
        line += sql[body.end..end].bytes().filter(|b| *b == b'\n').count() as u32;
        utf16 += sql[body.start..end].encode_utf16().count() as u32;
        let take = match scope {
            EditorScope::All => true,
            EditorScope::Statement => index == caret,
            EditorScope::Selection => {
                let overlaps = selected.start < end && selected.end > body.start;
                if overlaps && (selected.start > body.start || selected.end < body.end) {
                    return Err(QueryError::new(
                        Failure::Invalid,
                        "Select one or more complete DuckDB statements.",
                    ));
                }
                overlaps
            }
        };
        if take {
            units.push(Unit {
                range: EditorRange {
                    from: start_units,
                    to: utf16,
                    start_line,
                    end_line,
                },
                text: snapshot.clone(),
                bytes: body.start..end,
                owner: owner.clone(),
            });
        }
        prior = end;
    }
    if units.is_empty() {
        return Err(QueryError::new(
            Failure::Invalid,
            "Select one or more complete DuckDB statements.",
        ));
    }
    Ok(units)
}

pub(super) fn format(sql: &str) -> Result<String, QueryError> {
    let tokens = lex(sql)?;
    let mut out = String::with_capacity(sql.len());
    let mut last = 0;
    let mut previous = "";
    let mut was_comment = false;
    let mut projection = false;
    let mut depth = 0usize;
    for token in tokens {
        let text = &sql[token.span.clone()];
        let gap = &sql[last..token.span.start];
        let keyword = token.kind == Kind::Word
            && previous != "."
            && matches!(
                text.to_ascii_uppercase().as_str(),
                "SELECT"
                    | "WHERE"
                    | "FROM"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "LIMIT"
                    | "ASC"
                    | "DESC"
                    | "AS"
                    | "AND"
                    | "OR"
                    | "IS"
                    | "NOT"
                    | "NULL"
                    | "SUM"
                    | "COUNT"
            );
        let upper = if keyword {
            text.to_ascii_uppercase()
        } else {
            String::new()
        };
        if depth == 0 && upper == "SELECT" {
            projection = true;
        }
        if depth == 0 && upper == "FROM" {
            projection = false;
        }
        if token.kind == Kind::Comment || was_comment || last == 0 {
            out.push_str(gap);
        } else if previous == ";"
            || (depth == 0
                && matches!(
                    upper.as_str(),
                    "FROM" | "WHERE" | "ORDER" | "LIMIT" | "GROUP"
                ))
        {
            out.push('\n');
        } else if depth == 0 && projection && previous == "," {
            out.push_str("\n       ");
        } else {
            out.push_str(gap);
        }
        out.push_str(if keyword { &upper } else { text });
        if text == "(" {
            depth += 1;
        } else if text == ")" {
            depth = depth.saturating_sub(1);
        }
        previous = text;
        last = token.span.end;
        was_comment = token.kind == Kind::Comment;
    }
    out.push_str(&sql[last..]);
    if out.len() > MAX_SQL {
        return Err(QueryError::limit());
    }
    Ok(out)
}
