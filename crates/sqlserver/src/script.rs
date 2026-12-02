use crate::{Error, Kind};
#[derive(Clone, Copy, PartialEq)]
enum Lex {
    Code,
    Single,
    Quoted,
    Bracket,
    Comment(usize),
}
fn scan(row: &str, mut mode: Lex) -> Lex {
    let b = row.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied();
        i += 1;
        match mode {
            Lex::Code => match (c, next) {
                (b'-', Some(b'-')) => break,
                (b'/', Some(b'*')) => {
                    mode = Lex::Comment(1);
                    i += 1
                }
                (b'\'', _) => mode = Lex::Single,
                (b'"', _) => mode = Lex::Quoted,
                (b'[', _) => mode = Lex::Bracket,
                _ => {}
            },
            Lex::Comment(n) => match (c, next) {
                (b'/', Some(b'*')) => {
                    mode = Lex::Comment(n + 1);
                    i += 1
                }
                (b'*', Some(b'/')) => {
                    mode = if n == 1 {
                        Lex::Code
                    } else {
                        Lex::Comment(n - 1)
                    };
                    i += 1
                }
                _ => {}
            },
            _ => {
                let closing = match mode {
                    Lex::Single => b'\'',
                    Lex::Quoted => b'"',
                    _ => b']',
                };
                if c == closing {
                    if next == Some(closing) {
                        i += 1;
                    } else {
                        mode = Lex::Code
                    }
                }
            }
        }
    }
    mode
}
pub(super) struct Part {
    pub(super) sql: std::ops::Range<usize>,
    // A caret on GO or its line ending selects the preceding batch.
    through: usize,
    pub(super) repeat: usize,
}
fn invalid() -> Error {
    Error::new(Kind::Invalid)
}
fn validate_source(sql: &str) -> Result<(), Error> {
    if sql.is_empty() || sql.len() > 512 * 1024 || sql.contains('\0') {
        Err(invalid())
    } else {
        Ok(())
    }
}
pub(super) fn parts(sql: &str) -> Result<Vec<Part>, Error> {
    validate_source(sql)?;
    let mut out = Vec::new();
    let mut mode = Lex::Code;
    let mut start = 0;
    let mut line_start = 0;
    let mut count = 0;
    while line_start < sql.len() {
        let rest = &sql[line_start..];
        let len = rest.find(['\n', '\r']).map_or(rest.len(), |i| {
            i + if rest.as_bytes()[i..].starts_with(b"\r\n") {
                2
            } else {
                1
            }
        });
        let end = line_start + len;
        let line = &sql[line_start..end];
        let plain = line.split_once("--").map_or(line, |(left, _)| left).trim();
        let mut words = plain.split_ascii_whitespace();
        if mode == Lex::Code && words.next().is_some_and(|w| w.eq_ignore_ascii_case("go")) {
            let repeat = match words.next() {
                None => 1,
                Some(n) if n.bytes().all(|b| b.is_ascii_digit()) => {
                    n.parse().map_err(|_| invalid())?
                }
                _ => return Err(invalid()),
            };
            if words.next().is_some() || !(1..=16).contains(&repeat) {
                return Err(invalid());
            }
            if !sql[start..line_start].trim().is_empty() {
                count += repeat;
                if count > 32 {
                    return Err(invalid());
                }
                out.push(Part {
                    sql: start..line_start,
                    through: end,
                    repeat,
                });
            }
            start = end;
        } else {
            mode = scan(line, mode);
        }
        line_start = end;
    }
    if !sql[start..].trim().is_empty() {
        count += 1;
        out.push(Part {
            sql: start..sql.len(),
            through: sql.len(),
            repeat: 1,
        });
    }
    if out.is_empty() || count > 32 {
        return Err(invalid());
    }
    Ok(out)
}
/// Split SQL Server utility batch terminators only outside strings, bracketed
/// identifiers and nested comments. T-SQL statement parsing stays with the server.
pub fn batches(sql: &str) -> Result<Vec<&str>, Error> {
    Ok(parts(sql)?
        .into_iter()
        .flat_map(|part| std::iter::repeat_n(&sql[part.sql], part.repeat))
        .collect())
}
fn byte_offset(source: &str, utf16: u32) -> Result<usize, Error> {
    let mut position = 0;
    for (byte, c) in source.char_indices() {
        if position == utf16 {
            return Ok(byte);
        }
        position += c.len_utf16() as u32;
        if position > utf16 {
            return Err(invalid());
        }
    }
    if position == utf16 {
        Ok(source.len())
    } else {
        Err(invalid())
    }
}
/// `start` and `end` are UTF-16 editor offsets. A single-batch request omits
/// its GO separator and therefore submits the selected batch exactly once.
pub fn scoped_sql<'a>(
    source: &'a str,
    scope: &str,
    start: u32,
    end: u32,
) -> Result<&'a str, Error> {
    validate_source(source)?;
    if scope == "all" {
        parts(source)?;
        return Ok(source);
    }
    if start > end {
        return Err(invalid());
    }
    let first = byte_offset(source, start)?;
    let last = byte_offset(source, end)?;
    match scope {
        "selection" => {
            let text = &source[first..last];
            parts(text)?;
            Ok(text)
        }
        "batch" => {
            let parts = parts(source)?;
            let part = parts
                .iter()
                .find(|p| first < p.through)
                .or_else(|| parts.last())
                .ok_or_else(invalid)?;
            Ok(&source[part.sql.clone()])
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_identifiers_strings_nested_comments_and_counted_batches() {
        let batch = "SELECT N'a''b\r\nGO\r\nc', [x]]\r\nGO\r\ny], \"quoted\nGO\nident\";\n/* a /* nested */\nGO\nstill a comment */\n";
        let sql = format!("{batch}gO 2 -- replay\r\nSELECT 2;");
        assert_eq!(batches(&sql).unwrap(), vec![batch, batch, "SELECT 2;"]);
    }
    #[test]
    fn editor_scopes_use_utf16_exclude_counted_go_and_preserve_exact_selection() {
        let sql = "SELECT N'😀';\rGO 2\rSELECT 2;";
        assert_eq!(scoped_sql(sql, "batch", 14, 14).unwrap(), "SELECT N'😀';\r");
        assert_eq!(scoped_sql(sql, "batch", 19, 19).unwrap(), "SELECT 2;");
        assert_eq!(scoped_sql(sql, "selection", 8, 12).unwrap(), "'😀'");
        assert_eq!(scoped_sql(sql, "all", 0, 0).unwrap(), sql);
        assert_eq!(batches(sql).unwrap().len(), 3);
        assert!(scoped_sql(sql, "selection", 10, 11).is_err());
        assert!(scoped_sql(sql, "selection", 1, 1).is_err());
        assert!(scoped_sql(sql, "batch", 100, 100).is_err());
    }
    #[test]
    fn rejects_invalid_delimiters_before_any_submission() {
        for s in [
            "SELECT 1\nGO 0",
            "SELECT 1\nGO -1",
            "SELECT 1\nGO 17",
            "SELECT 1\nGO 2 extra",
            "GO",
            "\0",
            "   ",
        ] {
            assert_eq!(batches(s).unwrap_err().kind, Kind::Invalid, "{s:?}");
        }
        assert!(batches(&"SELECT 1\nGO 16\n".repeat(3)).is_err());
    }
}
