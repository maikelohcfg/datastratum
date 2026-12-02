use crate::{Error, Kind, script::parts};
use std::ops::Range;

#[derive(PartialEq)]
enum Lexeme {
    Word,
    Space,
    Protected,
    Symbol,
}

fn token(text: &str) -> Result<(Lexeme, usize), Error> {
    let b = text.as_bytes();
    let first = b[0];
    if first.is_ascii_whitespace() {
        return Ok((
            Lexeme::Space,
            b.iter().take_while(|c| c.is_ascii_whitespace()).count(),
        ));
    }
    let word =
        |c: u8| c.is_ascii_alphanumeric() || c >= 128 || matches!(c, b'_' | b'@' | b'#' | b'$');
    if word(first) {
        return Ok((Lexeme::Word, b.iter().take_while(|c| word(**c)).count()));
    }
    if b.starts_with(b"--") {
        return Ok((
            Lexeme::Protected,
            text.find(['\n', '\r']).unwrap_or(b.len()),
        ));
    }
    if b.starts_with(b"/*") {
        let mut depth = 1;
        let mut i = 2;
        while i < b.len() {
            if b[i..].starts_with(b"/*") {
                depth += 1;
                i += 2;
            } else if b[i..].starts_with(b"*/") {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Ok((Lexeme::Protected, i));
                }
            } else {
                i += 1;
            }
        }
        return Err(Error::new(Kind::Invalid));
    }
    let closing = match first {
        b'\'' | b'"' => first,
        b'[' => b']',
        _ => return Ok((Lexeme::Symbol, 1)),
    };
    let mut i = 1;
    while i < b.len() {
        if b[i] == closing {
            i += 1;
            if b.get(i) != Some(&closing) {
                return Ok((Lexeme::Protected, i));
            }
        }
        i += 1;
    }
    Err(Error::new(Kind::Invalid))
}

fn starts_clause(word: &str) -> bool {
    [
        "SELECT", "FROM", "WHERE", "GROUP", "ORDER", "JOIN", "HAVING", "UNION", "VALUES", "SET",
        "OUTPUT",
    ]
    .iter()
    .any(|w| word.eq_ignore_ascii_case(w))
}
fn transform(text: &str, out: &mut String) -> Result<(), Error> {
    let mut rest = text;
    let mut started = false;
    while !rest.is_empty() {
        let (kind, end) = token(rest)?;
        let (current, next) = rest.split_at(end);
        let horizontal = kind == Lexeme::Space && current.bytes().all(|b| b == b' ' || b == b'\t');
        let split = if started && horizontal && !next.is_empty() {
            let (next_kind, next_end) = token(next)?;
            next_kind == Lexeme::Word && starts_clause(&next[..next_end])
        } else {
            false
        };
        if split {
            out.push('\n');
        } else {
            out.push_str(current);
        }
        started |= kind != Lexeme::Space;
        rest = next;
    }
    Ok(())
}
fn same_tokens(mut before: &str, mut after: &str) -> Result<bool, Error> {
    while !before.is_empty() && !after.is_empty() {
        let (original, n) = token(before)?;
        let (candidate, m) = token(after)?;
        if original != candidate || (original != Lexeme::Space && before[..n] != after[..m]) {
            return Ok(false);
        }
        before = &before[n..];
        after = &after[m..];
    }
    Ok(before.is_empty() && after.is_empty())
}
/// Insert clause breaks only at existing horizontal whitespace. Preserve
/// literals, identifiers, comments, operators, exact GO delimiters and counts.
pub fn format_sql(source: &str) -> Result<String, Error> {
    let batches = parts(source)?;
    let mut output = String::with_capacity(source.len());
    let mut cursor = 0;
    for batch in &batches {
        let Range { start, end } = batch.sql.clone();
        output.push_str(&source[cursor..start]);
        transform(&source[start..end], &mut output)?;
        cursor = end;
    }
    output.push_str(&source[cursor..]);
    let formatted = parts(&output)?;
    if formatted.len() != batches.len() {
        return Err(Error::new(Kind::Invalid));
    }
    for (original, new) in batches.iter().zip(formatted) {
        if original.repeat != new.repeat
            || !same_tokens(&source[original.sql.clone()], &output[new.sql])?
        {
            return Err(Error::new(Kind::Invalid));
        }
    }
    Ok(output)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_literals_comments_and_each_go_boundary() {
        let sql = "SELECT N' from ''where''' AS [FROM here] FROM dbo.x -- ignored WHERE\r\nWHERE c=@limit;\r\nGO 2 -- repeat\r\nSELECT /* WHERE /* FROM */ n */ 1 FROM dbo.y;";
        let formatted = format_sql(sql).unwrap();
        assert!(formatted.contains("AS [FROM here]\nFROM dbo.x -- ignored WHERE\r\nWHERE"));
        assert!(formatted.contains("GO 2 -- repeat\r\nSELECT /* WHERE /* FROM */ n */ 1\nFROM"));
        assert_eq!(format_sql(&formatted).unwrap(), formatted);
        assert!(format_sql("SELECT 'unterminated WHERE a").is_err());
        assert!(format_sql("SELECT 1\nGO 17").is_err());
    }
}
