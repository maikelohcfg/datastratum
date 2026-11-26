use std::ops::Range;

use pgtk_sql::TokenKind;

use crate::source::{Source, Token};
use crate::{Error, Island, MAX_SQL_BYTES, recover, selection, strict};

/// Validate an editor-proposed replacement without changing the draft. An empty
/// selection formats the entire document. Each comparison uses both unchanged
/// neighbors, so a selection cannot make text inside a literal executable SQL.
pub fn validate_format(source: &str, start: u32, end: u32, candidate: &str) -> Result<(), Error> {
    let before = Source::new(source)?;
    let mut range = before.bytes(start, end)?;
    if range.is_empty() {
        range = 0..source.len();
    }
    if candidate.len() > MAX_SQL_BYTES - (source.len() - range.len()) {
        return Err(Error::TooLarge);
    }
    check_cut(&before, &range)?;

    let mut replaced = String::with_capacity(source.len() - range.len() + candidate.len());
    replaced.push_str(&source[..range.start]);
    replaced.push_str(candidate);
    replaced.push_str(&source[range.end..]);
    let after = Source::new(&replaced)?;
    let changed = range.start..range.start + candidate.len();
    check_cut(&after, &changed)?;
    if !same_tokens(&before, &after) || !same_comments(&before, &after) {
        return Err(Error::FormatChanged);
    }

    // A complete document must remain complete. In a partially written tab,
    // format complete selected siblings only; unresolved text is never repaired.
    let before_shape = shape(&before, range)?;
    let after_shape = shape(&after, changed)?;
    if before_shape == after_shape {
        Ok(())
    } else {
        Err(Error::FormatChanged)
    }
}

fn check_cut(source: &Source<'_>, range: &Range<usize>) -> Result<(), Error> {
    if !source.safe_cut(range.start) || !source.safe_cut(range.end) {
        return Err(Error::IncompleteSelection);
    }
    if source.tokens_in(range).is_empty() {
        return Err(Error::Empty);
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct StatementShape<'a> {
    rejected: bool,
    tokens: Range<usize>,
    parameters: Vec<(usize, &'a str)>,
}

fn shape<'a>(source: &Source<'a>, range: Range<usize>) -> Result<Vec<StatementShape<'a>>, Error> {
    let islands = match strict(source) {
        Ok(islands) => islands,
        Err(Error::Syntax) if range != (0..source.text.len()) => {
            let islands = recover(source)?;
            if !selection(source, &islands, range)?
                .iter()
                .any(|i| i.core.is_some())
            {
                return Err(Error::Empty);
            }
            islands
        }
        Err(e) => return Err(e),
    };
    if islands.iter().any(|i| i.lexical_change) {
        return Err(Error::LexicalSetting);
    }
    if !islands.iter().any(|i| i.core.is_some()) {
        return Err(Error::Empty);
    }
    // Ordinal token ranges remain stable when whitespace and keyword case change.
    Ok(islands
        .iter()
        .map(|i: &Island| StatementShape {
            rejected: i.rejected,
            tokens: source
                .tokens
                .partition_point(|t| t.span.start < i.span.start)
                ..source.tokens.partition_point(|t| t.span.end <= i.span.end),
            parameters: i
                .parameters
                .iter()
                .map(|site| {
                    (
                        source.tokens.partition_point(|t| t.span.start < site.start),
                        &source.text[site.clone()],
                    )
                })
                .collect(),
        })
        .collect())
}

fn same_tokens(before: &Source<'_>, after: &Source<'_>) -> bool {
    if before.tokens.len() != after.tokens.len() {
        return false;
    }
    let mut previous: Option<(&Token, &Token)> = None;
    for (left, right) in before.tokens.iter().zip(&after.tokens) {
        let a = &before.text[left.span.clone()];
        let b = &after.text[right.span.clone()];
        if left.kind != right.kind || (a != b && !same_keyword(left.kind, a, b)) {
            return false;
        }
        if let Some((previous_left, previous_right)) = previous
            && a.starts_with('\'')
            && before.text[previous_left.span.clone()].ends_with('\'')
        {
            let old_gap = &before.text[previous_left.span.end..left.span.start];
            let new_gap = &after.text[previous_right.span.end..right.span.start];
            if old_gap.contains(['\r', '\n']) != new_gap.contains(['\r', '\n']) {
                return false;
            }
        }
        previous = Some((left, right));
    }
    true
}

fn same_keyword(kind: TokenKind, a: &str, b: &str) -> bool {
    kind != TokenKind::ColIdText
        && kind != TokenKind::LexicalError
        && a.eq_ignore_ascii_case(b)
        && a.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && a.bytes().all(|c| c.is_ascii_alphabetic() || c == b'_')
}

fn same_comments(before: &Source<'_>, after: &Source<'_>) -> bool {
    before.comments.len() == after.comments.len()
        && before.comments.iter().zip(&after.comments).all(|(a, b)| {
            before.text[a.clone()] == after.text[b.clone()]
                && before.tokens.partition_point(|t| t.span.end <= a.start)
                    == after.tokens.partition_point(|t| t.span.end <= b.start)
        })
}
