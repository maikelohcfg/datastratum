use rusqlite::ffi;
use std::{ffi::CString, fmt, ops::Range, sync::Arc};

const SQL_BYTES: usize = 512 * 1024;
const MAX_UNITS: usize = 128;
const MAX_TOKENS: usize = 100_000;
const COMPLETE_SCAN_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Statement,
    Selection,
    All,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntaxError {
    Limit,
    Range,
    Empty,
    Partial,
    Incomplete,
    UnsupportedFormat,
}
impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
        Self::Limit => "The SQLite draft exceeds the editor's size or complexity limit.", Self::Range => "The selection is outside the draft or splits a Unicode character.", Self::Empty => "There is no SQLite statement at this location.", Self::Partial => "Select complete SQLite statements.", Self::Incomplete => "Complete the quoted text, comment or SQLite statement before running it.", Self::UnsupportedFormat => "This SQL cannot be formatted while preserving its exact tokens and statement boundaries.",
    })
    }
}
impl std::error::Error for SyntaxError {}
#[derive(Clone, Debug)]
pub struct Unit {
    pub from: u32,
    pub to: u32,
    pub start_line: u32,
    pub end_line: u32,
    source: Arc<str>,
    bytes: Range<usize>,
    pub(super) command: Command,
}
impl Unit {
    pub fn sql(&self) -> &str {
        &self.source[self.bytes.clone()]
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Dml,
    Control,
    Vacuum,
    Other,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Word,
    Quoted,
    Parameter,
    Comment,
    Symbol,
    Semicolon,
}
#[derive(Debug)]
struct Token {
    kind: Kind,
    bytes: Range<usize>,
}
struct Span {
    core: Range<usize>,
    end: usize,
    command: Command,
}
struct Document<'a> {
    sql: &'a str,
    tokens: Vec<Token>,
    spans: Vec<Span>,
}

fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}
fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b >= 128 || matches!(b, b'_' | b'$')
}
fn lex(sql: &str) -> Result<Vec<Token>, SyntaxError> {
    if sql.len() > SQL_BYTES {
        return Err(SyntaxError::Limit);
    }
    if sql.as_bytes().contains(&0) {
        return Err(SyntaxError::Incomplete);
    }
    let b = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        i += 1;
        if space(c) {
            continue;
        }
        let kind = match c {
            b'-' if b.get(i) == Some(&b'-') => {
                i += 1;
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                Kind::Comment
            }
            b'/' if b.get(i) == Some(&b'*') => {
                i += 1;
                let close = sql[i..].find("*/").ok_or(SyntaxError::Incomplete)?;
                i += close + 2;
                Kind::Comment
            }
            b'\'' | b'"' | b'`' | b'[' => {
                let end = if c == b'[' { b']' } else { c };
                loop {
                    let next = b[i..]
                        .iter()
                        .position(|v| *v == end)
                        .ok_or(SyntaxError::Incomplete)?;
                    i += next + 1;
                    if c == b'[' || b.get(i) != Some(&end) {
                        break;
                    }
                    i += 1;
                }
                Kind::Quoted
            }
            b'?' => {
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                Kind::Parameter
            }
            b'$' | b':' | b'@' | b'#' => {
                let mut named = false;
                while let Some(&next) = b.get(i) {
                    if word(next) {
                        named = true;
                        i += 1;
                    } else if b[i..].starts_with(b"::") {
                        i += 2;
                    } else if next == b'(' && named {
                        i += 1;
                        while b.get(i).is_some_and(|n| !space(*n) && *n != b')') {
                            i += 1;
                        }
                        if b.get(i) != Some(&b')') {
                            return Err(SyntaxError::Incomplete);
                        }
                        i += 1;
                        break;
                    } else {
                        break;
                    }
                }
                Kind::Parameter
            }
            b';' => Kind::Semicolon,
            c if word(c) => {
                while i < b.len() && word(b[i]) {
                    i += 1;
                }
                Kind::Word
            }
            _ => Kind::Symbol,
        };
        if tokens.len() >= MAX_TOKENS {
            return Err(SyntaxError::Limit);
        }
        tokens.push(Token {
            kind,
            bytes: start..i,
        });
    }
    Ok(tokens)
}

pub(crate) fn rebuild_body<'a>(
    sql: &'a str,
    constraint: &str,
) -> Result<(&'a str, &'a str), &'static str> {
    const DEFINITION: &str = "The SQLite table definition cannot be copied losslessly.";
    let tokens = lex(sql).map_err(|_| DEFINITION)?;
    let tokens = tokens
        .iter()
        .filter(|token| token.kind != Kind::Comment)
        .collect::<Vec<_>>();
    let get = |index: usize| tokens.get(index).map(|token| &sql[token.bytes.clone()]);
    if !get(0).is_some_and(|s| s.eq_ignore_ascii_case("CREATE"))
        || !get(1).is_some_and(|s| s.eq_ignore_ascii_case("TABLE"))
        || get(3) != Some("(")
        || tokens.iter().any(|token| token.kind == Kind::Semicolon)
    {
        return Err(DEFINITION);
    }
    let mut depth = 0;
    let mut inside = None;
    for (index, token) in tokens.iter().enumerate().skip(3) {
        let text = &sql[token.bytes.clone()];
        match text {
            "(" if token.kind == Kind::Symbol => depth += 1,
            ")" if token.kind == Kind::Symbol => {
                depth -= 1;
                if depth == 0 {
                    inside = Some((index, token.bytes.start));
                    break;
                }
            }
            _ if token.kind == Kind::Word && text.eq_ignore_ascii_case("AUTOINCREMENT") => {
                return Err(
                    "Rebuilding an AUTOINCREMENT table would require preserving its sequence high-water mark.",
                );
            }
            _ if token.kind == Kind::Word
                && text.eq_ignore_ascii_case("CONSTRAINT")
                && get(index + 1).is_some_and(|name| identifier_eq(name, constraint)) =>
            {
                return Err("A SQLite constraint already uses that name.");
            }
            _ => {}
        }
    }
    let (last, close) = inside.ok_or(DEFINITION)?;
    let modifiers = tokens[last + 1..]
        .iter()
        .map(|token| sql[token.bytes.clone()].to_ascii_uppercase())
        .collect::<Vec<_>>();
    let modifiers = modifiers.iter().map(String::as_str).collect::<Vec<_>>();
    if !matches!(
        modifiers.as_slice(),
        [] | ["STRICT"]
            | ["WITHOUT", "ROWID"]
            | ["STRICT", ",", "WITHOUT", "ROWID"]
            | ["WITHOUT", "ROWID", ",", "STRICT"]
    ) {
        return Err(DEFINITION);
    }
    Ok((&sql[tokens[3].bytes.start..close], &sql[close..]))
}

pub(crate) fn schema_has_clause(sql: &str, clause: &str) -> bool {
    let significant = |text: &str| {
        lex(text).ok().map(|tokens| {
            tokens
                .into_iter()
                .filter(|token| token.kind != Kind::Comment)
                .map(|token| token.bytes)
                .collect::<Vec<_>>()
        })
    };
    let Some((outer, inner)) = significant(sql).zip(significant(clause)) else {
        return false;
    };
    !inner.is_empty()
        && outer.windows(inner.len()).any(|window| {
            window
                .iter()
                .zip(&inner)
                .all(|(outer, inner)| sql[outer.clone()] == clause[inner.clone()])
        })
}

fn identifier_eq(raw: &str, name: &str) -> bool {
    let Some(first) = raw.chars().next() else {
        return false;
    };
    match first {
        '[' => raw[1..raw.len() - 1].eq_ignore_ascii_case(name),
        '"' | '\'' | '`' => {
            let unescaped =
                raw[1..raw.len() - 1].replace(&format!("{first}{first}"), &first.to_string());
            unescaped.eq_ignore_ascii_case(name)
        }
        _ => raw.eq_ignore_ascii_case(name),
    }
}
fn complete(sql: &str, final_unit: bool, work: &mut usize) -> Result<bool, SyntaxError> {
    *work = work.checked_sub(sql.len()).ok_or(SyntaxError::Limit)?;
    let mut bytes = sql.as_bytes().to_vec();
    if final_unit {
        bytes.extend_from_slice(b"\n;");
    }
    let text = CString::new(bytes).map_err(|_| SyntaxError::Incomplete)?;
    // SAFETY: sqlite3_complete inspects this NUL-terminated buffer and never prepares SQL.
    match unsafe { ffi::sqlite3_complete(text.as_ptr()) } {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(SyntaxError::Limit),
    }
}
fn command(sql: &str, tokens: &[Token]) -> Command {
    let mut cte = false;
    let mut depth = 0;
    for t in tokens.iter().filter(|t| t.kind != Kind::Comment) {
        let value = &sql[t.bytes.clone()];
        if value == "(" {
            depth += 1;
            continue;
        }
        if value == ")" {
            depth -= 1;
            continue;
        }
        if depth != 0 {
            continue;
        }
        if value.eq_ignore_ascii_case("WITH") {
            cte = true;
            continue;
        }
        if ["INSERT", "REPLACE", "UPDATE", "DELETE"]
            .iter()
            .any(|k| value.eq_ignore_ascii_case(k))
        {
            return Command::Dml;
        }
        if ["BEGIN", "COMMIT", "END", "ROLLBACK", "RELEASE", "SAVEPOINT"]
            .iter()
            .any(|k| value.eq_ignore_ascii_case(k))
        {
            return Command::Control;
        }
        if value.eq_ignore_ascii_case("VACUUM") {
            return Command::Vacuum;
        }
        if !cte || value.eq_ignore_ascii_case("SELECT") {
            return Command::Other;
        }
    }
    Command::Other
}
impl<'a> Document<'a> {
    fn new(sql: &'a str) -> Result<Self, SyntaxError> {
        let tokens = lex(sql)?;
        let mut spans = Vec::new();
        let mut first: Option<usize> = None;
        let mut last = 0;
        let mut remaining = COMPLETE_SCAN_BYTES;
        for (i, t) in tokens.iter().enumerate() {
            match t.kind {
                Kind::Comment => (),
                Kind::Semicolon => {
                    if let Some(begin) = first {
                        let start = tokens[begin].bytes.start;
                        if complete(&sql[start..t.bytes.end], false, &mut remaining)? {
                            spans.push(Span {
                                core: start..last,
                                end: t.bytes.end,
                                command: command(sql, &tokens[begin..i]),
                            });
                            first = None;
                        } else {
                            last = t.bytes.end;
                        }
                    }
                }
                _ => {
                    first.get_or_insert(i);
                    last = t.bytes.end;
                }
            }
            if spans.len() > MAX_UNITS {
                return Err(SyntaxError::Limit);
            }
        }
        if let Some(begin) = first {
            let start = tokens[begin].bytes.start;
            if !complete(&sql[start..], true, &mut remaining)? {
                return Err(SyntaxError::Incomplete);
            }
            spans.push(Span {
                core: start..last,
                end: sql.len(),
                command: command(sql, &tokens[begin..]),
            });
        }
        if spans.len() > MAX_UNITS {
            return Err(SyntaxError::Limit);
        }
        Ok(Self { sql, tokens, spans })
    }
    fn text(&self, t: &Token) -> &str {
        &self.sql[t.bytes.clone()]
    }
    fn safe_cut(&self, b: usize) -> bool {
        !self
            .tokens
            .iter()
            .any(|t| t.bytes.start < b && b < t.bytes.end)
    }
}
// Map editor UTF-16 offsets without allowing a half-surrogate or O(statements × draft) re-scans.
struct Offsets(Vec<(usize, u32, u32)>);
impl Offsets {
    fn new(sql: &str) -> Self {
        let mut marks = vec![(0, 0, 1)];
        let mut units = 0;
        let mut line = 1;
        for (i, c) in sql.char_indices() {
            units += c.len_utf16() as u32;
            let next = i + c.len_utf8();
            let newline = c == '\n' || c == '\r' && sql.as_bytes().get(next) != Some(&b'\n');
            if newline {
                line += 1;
            }
            if !c.is_ascii() || newline {
                marks.push((next, units, line));
            }
        }
        Self(marks)
    }
    fn byte(&self, sql: &str, unit: u32) -> Result<usize, SyntaxError> {
        let (i, u, _) = self.0[self.0.partition_point(|m| m.1 <= unit) - 1];
        let byte = i + (unit - u) as usize;
        if !sql.is_char_boundary(byte) {
            return Err(SyntaxError::Range);
        }
        Ok(byte)
    }
    fn at(&self, byte: usize) -> (u32, u32) {
        let (i, u, line) = self.0[self.0.partition_point(|m| m.0 <= byte) - 1];
        (u + (byte - i) as u32, line)
    }
}
pub fn plan(sql: &str, start: u32, end: u32, scope: Scope) -> Result<Vec<Unit>, SyntaxError> {
    let doc = Document::new(sql)?;
    let pos = Offsets::new(sql);
    if start > end {
        return Err(SyntaxError::Range);
    }
    let selected = pos.byte(sql, start)?..pos.byte(sql, end)?;
    let range = match scope {
        Scope::All => 0..sql.len(),
        Scope::Selection => {
            if !doc.safe_cut(selected.start) || !doc.safe_cut(selected.end) {
                return Err(SyntaxError::Partial);
            }
            selected
        }
        Scope::Statement => {
            let s = doc
                .spans
                .iter()
                .find(|s| selected.end < s.end)
                .or_else(|| doc.spans.last())
                .ok_or(SyntaxError::Empty)?;
            s.core.start..s.end
        }
    };
    let mut result = Vec::new();
    let snapshot: Arc<str> = sql.into();
    let mut start = 0;
    for (index, s) in doc.spans.iter().enumerate() {
        let prior = start;
        start = s.end;
        if range.start >= s.core.end || range.end <= s.core.start {
            continue;
        }
        if range.start > s.core.start || range.end < s.core.end {
            return Err(SyntaxError::Partial);
        }
        let finish = if index + 1 == doc.spans.len() {
            sql.len()
        } else {
            s.end
        };
        let bytes = prior.max(range.start)..finish.min(range.end);
        result.push(Unit {
            from: pos.at(bytes.start).0,
            to: pos.at(bytes.end).0,
            start_line: pos.at(s.core.start).1,
            end_line: pos.at(s.core.end - 1).1,
            bytes,
            source: snapshot.clone(),
            command: s.command,
        });
    }
    if result.is_empty() {
        return Err(SyntaxError::Empty);
    }
    Ok(result)
}

pub(super) fn only_trivia(sql: &str) -> bool {
    lex(sql).is_ok_and(|t| {
        t.iter()
            .all(|v| matches!(v.kind, Kind::Semicolon | Kind::Comment))
    })
}

fn clause(text: &str) -> bool {
    [
        "FROM", "WHERE", "ORDER", "GROUP", "HAVING", "LIMIT", "UNION",
    ]
    .iter()
    .any(|x| text.eq_ignore_ascii_case(x))
}
#[derive(Clone, Copy, Default)]
struct Style {
    keyword: bool,
    new_line: bool,
    projection_comma: bool,
}

fn styles(doc: &Document<'_>, require_select: bool) -> Result<Vec<Style>, SyntaxError> {
    let mut styles = vec![Style::default(); doc.tokens.len()];
    for span in &doc.spans {
        let first = doc
            .tokens
            .partition_point(|t| t.bytes.start < span.core.start);
        let end = doc.tokens.partition_point(|t| t.bytes.end <= span.end);
        if !doc.text(&doc.tokens[first]).eq_ignore_ascii_case("SELECT") {
            if require_select {
                return Err(SyntaxError::UnsupportedFormat);
            }
            continue;
        }
        let mut depth: usize = 0;
        let mut projection = true;
        let mut previous = "";
        for (i, token) in doc.tokens[first..end].iter().enumerate() {
            let text = doc.text(token);
            if token.kind == Kind::Comment {
                continue;
            }
            if require_select && token.kind == Kind::Parameter {
                return Err(SyntaxError::UnsupportedFormat);
            }
            let clause = depth == 0 && token.kind == Kind::Word && clause(text) && previous != ".";
            if clause {
                projection = false;
            }
            styles[first + i] = Style {
                keyword: i == 0
                    || clause
                    || (text.eq_ignore_ascii_case("AS") && previous != ".")
                    || (text.eq_ignore_ascii_case("BY")
                        && (previous.eq_ignore_ascii_case("ORDER")
                            || previous.eq_ignore_ascii_case("GROUP"))),
                new_line: clause,
                projection_comma: text == "," && depth == 0 && projection,
            };
            if text == "(" {
                depth += 1;
            }
            if text == ")" {
                depth = depth.checked_sub(1).ok_or(SyntaxError::UnsupportedFormat)?;
            }
            previous = text;
        }
        if depth != 0 {
            return Err(SyntaxError::UnsupportedFormat);
        }
    }
    Ok(styles)
}

pub fn format_sql(sql: &str) -> Result<String, SyntaxError> {
    let doc = Document::new(sql)?;
    if doc.spans.is_empty() {
        return Err(SyntaxError::Empty);
    }
    let style = styles(&doc, true)?;
    let mut out = String::with_capacity(sql.len());
    let mut end = 0;
    for (i, t) in doc.tokens.iter().enumerate() {
        let text = doc.text(t);
        if style[i].new_line || (i > 0 && doc.tokens[i - 1].kind == Kind::Semicolon) {
            out.push('\n');
        } else if i > 0 && style[i - 1].projection_comma {
            out.push_str("\n       ");
        } else {
            out.push_str(&sql[end..t.bytes.start]);
        }
        if style[i].keyword {
            out.push_str(&text.to_ascii_uppercase());
        } else {
            out.push_str(text);
        }
        end = t.bytes.end;
        if out.len() > SQL_BYTES {
            return Err(SyntaxError::Limit);
        }
    }
    out.push_str(&sql[end..]);
    validate_format(sql, &out)?;
    Ok(out)
}

fn boundaries<'a>(doc: &'a Document<'_>) -> impl Iterator<Item = (usize, usize)> + 'a {
    doc.spans.iter().map(|span| {
        (
            doc.tokens
                .partition_point(|t| t.bytes.start < span.core.start),
            doc.tokens.partition_point(|t| t.bytes.end <= span.end),
        )
    })
}

/// Validate the complete document, including the unchanged statements on either
/// side of a formatted selection. Token joins such as X'00', >= and 1e-2 stay
/// intact. A comma, parenthesis or statement separator has its own stable token.
pub fn validate_format(original: &str, formatted: &str) -> Result<(), SyntaxError> {
    let old = Document::new(original)?;
    let new = Document::new(formatted)?;
    if old.spans.is_empty() {
        return Err(SyntaxError::Empty);
    }
    if old.tokens.len() != new.tokens.len() || boundaries(&old).ne(boundaries(&new)) {
        return Err(SyntaxError::UnsupportedFormat);
    }
    let old_style = styles(&old, false)?;
    let new_style = styles(&new, false)?;
    for (i, (a, b)) in old.tokens.iter().zip(&new.tokens).enumerate() {
        let left = old.text(a);
        let right = new.text(b);
        if a.kind != b.kind
            || (left != right
                && !(old_style[i].keyword
                    && new_style[i].keyword
                    && left.eq_ignore_ascii_case(right)))
        {
            return Err(SyntaxError::UnsupportedFormat);
        }
        if i > 0 {
            let prev = &old.tokens[i - 1];
            let joined_old = prev.bytes.end == a.bytes.start;
            let joined_new = new.tokens[i - 1].bytes.end == b.bytes.start;
            let independent = |t: &str| matches!(t, "," | ";" | "(" | ")");
            if joined_old != joined_new && !independent(old.text(prev)) && !independent(left) {
                return Err(SyntaxError::UnsupportedFormat);
            }
        }
    }
    Ok(())
}
