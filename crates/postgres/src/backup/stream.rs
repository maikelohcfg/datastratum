//! Reads the SQL that pg_restore decodes from a custom archive as a stream: one
//! admitted statement, or one piece of COPY data, at a time. Memory is bounded by
//! the longest statement, never by the archive.
use super::*;
use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::time::Instant;

/// The longest single statement admitted, such as a function or view body.
pub(super) const STATEMENT_LIMIT: usize = 64 * 1024 * 1024;
/// The most tokens admitted in one statement, so lexing it stays within memory.
/// Quoted strings, quoted names and dollar-quoted bodies count as one token.
pub(super) const TOKEN_LIMIT: usize = 1_000_000;
/// An unattended run (a scheduled backup or the CLI) fails when the utility sends
/// nothing for this long. Nobody is watching it to choose Stop.
pub const UNATTENDED_STALL: Duration = Duration::from_secs(30 * 60);
/// COPY data is passed on in pieces of at most this size.
const CHUNK: usize = 64 * 1024;
/// How often a waiting read reports progress.
const TICK: Duration = Duration::from_secs(5);
/// A utility that sends nothing for this long is reported as idle.
pub(super) const STALL: Duration = Duration::from_secs(120);
/// How often a statement running on the server is reported.
pub(super) const SERVER_TICK: Duration = TICK;

/// Counts the work of one utility run, reports it, and stops it on request.
pub(super) struct Meter<'a> {
    pub stop: &'a AtomicBool,
    report: &'a (dyn Fn(&Progress) + Send + Sync),
    pub now: Progress,
    last_data: Instant,
    last_report: Instant,
    /// Unattended runs fail after this long without data.
    stall: Option<Duration>,
}
impl<'a> Meter<'a> {
    pub fn new(
        step: Step,
        stop: &'a AtomicBool,
        report: &'a (dyn Fn(&Progress) + Send + Sync),
    ) -> Self {
        let now = Instant::now();
        let meter = Self {
            stop,
            report,
            now: Progress {
                step,
                ..Progress::default()
            },
            last_data: now,
            last_report: now,
            stall: None,
        };
        report(&meter.now);
        meter
    }
    /// Fails the run when the utility sends nothing for `limit`.
    pub fn stall_after(mut self, limit: Option<Duration>) -> Self {
        self.stall = limit;
        self
    }
    fn publish(&mut self) {
        self.last_report = Instant::now();
        (self.report)(&self.now);
    }
    fn data(&mut self, n: usize) {
        self.now.bytes += n as u64;
        self.last_data = Instant::now();
        self.now.idle = None;
        if self.last_report.elapsed() >= Duration::from_secs(1) {
            self.publish();
        }
    }
    pub fn statement(&mut self) {
        self.now.statements += 1;
        if self.last_report.elapsed() >= Duration::from_secs(1) {
            self.publish();
        }
    }
    /// Reports how long PostgreSQL has been running the current statement, or, with
    /// None, that it finished. Time spent by the server is not utility idle time.
    pub fn server(&mut self, waited: Option<Duration>) {
        let was = self.now.server.is_some();
        self.now.server = waited;
        if waited.is_none() {
            self.last_data = Instant::now();
        }
        if waited.is_some() || was {
            self.publish();
        }
    }
    fn tick(&mut self) {
        let idle = self.last_data.elapsed();
        self.now.idle = (idle >= STALL).then_some(idle);
        self.publish();
    }
    /// One cancel-safe read that reports while it waits.
    pub async fn read<R: AsyncRead + Unpin>(&mut self, r: &mut R, buf: &mut [u8]) -> Result<usize> {
        let stop = self.stop;
        loop {
            check_stop(stop)?;
            let read = tokio::select! {
                biased;
                _ = stopped(stop) => return Err(Error::new("The local PostgreSQL utility was stopped.")),
                n = r.read(&mut *buf) => Some(n),
                _ = tokio::time::sleep(TICK) => None,
            };
            match read {
                Some(n) => {
                    let n = n.map_err(|_| {
                        Error::new("The native PostgreSQL utility output could not be read.")
                    })?;
                    self.data(n);
                    return Ok(n);
                }
                None => {
                    self.tick();
                    if let Some(limit) = self.stall
                        && self.last_data.elapsed() >= limit
                    {
                        return Err(Error::new(&format!(
                            "The PostgreSQL utility has sent no data for {} minutes. An unattended run stops then; run it from the desktop to keep waiting.",
                            limit.as_secs() / 60
                        )));
                    }
                }
            }
        }
    }
}

/// The final count of a step is reported when it ends, however it ends.
impl Drop for Meter<'_> {
    fn drop(&mut self) {
        self.publish();
    }
}

/// What the decoded stream holds next.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Item {
    /// An admitted statement, applied with the simple query protocol.
    Sql(String),
    /// An admitted `COPY name (columns) FROM stdin;`, followed by its data.
    Copy(String),
    /// Raw COPY data. It is never parsed as SQL.
    Data(Bytes),
    /// The `\.` line that ends COPY data. It is not sent.
    CopyEnd,
    /// The `\unrestrict` line and only comments after it.
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Preamble,
    Body,
    /// `escape`: the previous data byte was an unescaped backslash.
    Data {
        line_start: bool,
        escape: bool,
    },
    Trailer,
    Done,
}

pub(super) struct Decoder<'a, R> {
    input: R,
    meter: Meter<'a>,
    buf: Vec<u8>,
    start: usize,
    end: usize,
    eof: bool,
    open: String,
    close: String,
    state: State,
    pending: String,
}

fn surround() -> Error {
    Error::new("Unexpected commands surround the decoded archive.")
}
fn utf8(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| Error::new("The decoded archive is not UTF-8."))
}

impl<'a, R: AsyncRead + Unpin> Decoder<'a, R> {
    pub fn new(input: R, token: &str, meter: Meter<'a>) -> Self {
        Self {
            input,
            meter,
            buf: vec![0; CHUNK],
            start: 0,
            end: 0,
            eof: false,
            open: format!("\\restrict {token}"),
            close: format!("\\unrestrict {token}"),
            state: State::Preamble,
            pending: String::new(),
        }
    }
    pub fn meter(&mut self) -> &mut Meter<'a> {
        &mut self.meter
    }
    /// Reads more input after what is buffered. Returns false at the end.
    async fn fill(&mut self) -> Result<bool> {
        if self.eof {
            return Ok(false);
        }
        if self.start > 0 {
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        let n = self
            .meter
            .read(&mut self.input, &mut self.buf[self.end..])
            .await?;
        self.end += n;
        self.eof = n == 0;
        Ok(n > 0)
    }
    /// One line with its newline, at most `STATEMENT_LIMIT` bytes. None at the end.
    async fn line(&mut self) -> Result<Option<String>> {
        let mut out = Vec::new();
        loop {
            let available = &self.buf[self.start..self.end];
            let (take, done) = match available.iter().position(|&b| b == b'\n') {
                Some(i) => (i + 1, true),
                None => (available.len(), false),
            };
            if out.len() + take > STATEMENT_LIMIT {
                return Err(Error::new(
                    "A decoded statement exceeds the 64 MiB statement limit.",
                ));
            }
            out.extend_from_slice(&available[..take]);
            self.start += take;
            if done {
                return utf8(out).map(Some);
            }
            if !self.fill().await? {
                return if out.is_empty() {
                    Ok(None)
                } else {
                    utf8(out).map(Some)
                };
            }
        }
    }
    pub async fn next(&mut self) -> Result<Item> {
        loop {
            match self.state {
                State::Preamble => {
                    let line = self.line().await?.ok_or_else(|| {
                        Error::new("The installed decoder did not emit a supported SQL wrapper.")
                    })?;
                    let text = line.trim_end_matches(['\n', '\r']);
                    if text == self.open {
                        self.state = State::Body;
                    } else if !(text.trim().is_empty() || text.starts_with("--")) {
                        return Err(surround());
                    }
                }
                State::Body => {
                    if let Some(item) = self.statement().await? {
                        return Ok(item);
                    }
                }
                State::Data { line_start, escape } => return self.data(line_start, escape).await,
                State::Trailer => match self.line().await? {
                    None => self.state = State::Done,
                    Some(line) if line.trim().is_empty() || line.starts_with("--") => {}
                    Some(_) => return Err(surround()),
                },
                State::Done => return Ok(Item::End),
            }
        }
    }
    /// The next statement, or None after the `\\unrestrict` line.
    async fn statement(&mut self) -> Result<Option<Item>> {
        let mut statement = String::new();
        let mut scan = Scanner::default();
        loop {
            let line = if self.pending.is_empty() {
                match self.line().await? {
                    Some(line) => line,
                    None if statement.is_empty() => {
                        return Err(Error::new(
                            "The installed decoder did not emit a supported SQL wrapper.",
                        ));
                    }
                    None => {
                        return Err(Error::new(
                            "The decoded archive ends inside an incomplete statement.",
                        ));
                    }
                }
            } else {
                std::mem::take(&mut self.pending)
            };
            if statement.is_empty() {
                let text = line.trim_end_matches(['\n', '\r']);
                if text.trim().is_empty() || text.trim_start().starts_with("--") {
                    continue;
                }
                if text == self.close {
                    self.state = State::Trailer;
                    return Ok(None);
                }
            }
            match scan.feed(&line) {
                Some(end) => {
                    statement.push_str(&line[..end]);
                    let rest = &line[end..];
                    if !rest.trim().is_empty() {
                        self.pending = rest.to_owned();
                    }
                    if statement.len() > STATEMENT_LIMIT {
                        return Err(Error::new(
                            "A decoded statement exceeds the 64 MiB statement limit.",
                        ));
                    }
                    if scan.tokens > TOKEN_LIMIT {
                        return Err(Error::new(
                            "A decoded statement has more than 1,000,000 tokens.",
                        ));
                    }
                    self.meter.statement();
                    return match admit(&statement)? {
                        Kind::Plain => Ok(Some(Item::Sql(statement))),
                        Kind::Copy => {
                            if !self.pending.is_empty() {
                                return Err(Error::new(
                                    "COPY data must start on the line after its statement.",
                                ));
                            }
                            self.state = State::Data {
                                line_start: true,
                                escape: false,
                            };
                            Ok(Some(Item::Copy(statement)))
                        }
                    };
                }
                None => {
                    statement.push_str(&line);
                    if statement.len() > STATEMENT_LIMIT {
                        return Err(Error::new(
                            "A decoded statement exceeds the 64 MiB statement limit.",
                        ));
                    }
                    if scan.tokens > TOKEN_LIMIT {
                        return Err(Error::new(
                            "A decoded statement has more than 1,000,000 tokens.",
                        ));
                    }
                }
            }
        }
    }
    async fn data(&mut self, line_start: bool, mut escape: bool) -> Result<Item> {
        // The terminator is a line that is exactly `\.`. In COPY text format a
        // backslash in a value is always escaped, so no data line can equal it.
        let need = if line_start { 4 } else { 1 };
        while self.end - self.start < need && self.fill().await? {}
        let available = &self.buf[self.start..self.end];
        if available.is_empty() {
            return Err(Error::new("The decoded archive ends inside COPY data."));
        }
        if line_start {
            let terminator = [&b"\\.\n"[..], b"\\.\r\n"]
                .into_iter()
                .find(|end| available.starts_with(end))
                .map(<[u8]>::len)
                .or_else(|| {
                    (self.eof && matches!(available, b"\\." | b"\\.\r")).then_some(available.len())
                });
            if let Some(length) = terminator {
                self.start += length;
                self.state = State::Body;
                return Ok(Item::CopyEnd);
            }
        }
        let take = match available.iter().position(|&b| b == b'\n') {
            Some(i) => i + 1,
            None => available.len(),
        }
        .min(CHUNK);
        let piece = Bytes::copy_from_slice(&available[..take]);
        // PostgreSQL ends COPY data at `\.` anywhere in a line, and an escaped
        // newline continues the line. pg_dump writes neither inside data, so a line
        // that has either is refused rather than passed on.
        for &b in piece.iter() {
            if escape {
                if b == b'.' || b == b'\n' {
                    return Err(Error::new(
                        "The decoded COPY data contains an end marker inside a line.",
                    ));
                }
                escape = false;
            } else if b == b'\\' {
                escape = true;
            }
        }
        self.start += take;
        self.state = State::Data {
            line_start: piece.last() == Some(&b'\n'),
            escape,
        };
        Ok(Item::Data(piece))
    }
}

/// Finds the semicolon that ends a statement, outside quotes, comments and dollar
/// quotes. It only splits the stream: each piece is lexed again by `admit`, so a
/// wrong split is refused rather than applied.
#[derive(Default)]
struct Scanner {
    state: Quote,
    /// Tokens seen outside quotes and comments; a quoted string counts once.
    tokens: usize,
}
#[derive(Default, Clone, PartialEq, Eq)]
enum Quote {
    #[default]
    None,
    Single {
        escapes: bool,
    },
    Double,
    Dollar(String),
    Block(u32),
}
fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}
impl Scanner {
    /// Returns the byte offset just after the terminating semicolon, if the line has one.
    fn feed(&mut self, line: &str) -> Option<usize> {
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            let prev = if i == 0 { b'\n' } else { b[i - 1] };
            if matches!(self.state, Quote::None)
                && !c.is_ascii_whitespace()
                && !(word_byte(c) && word_byte(prev))
            {
                self.tokens += 1;
            }
            match &mut self.state {
                Quote::None => match c {
                    b'\'' => {
                        let escapes =
                            matches!(prev, b'E' | b'e') && (i < 2 || !word_byte(b[i - 2]));
                        self.state = Quote::Single { escapes };
                    }
                    b'"' => self.state = Quote::Double,
                    b'$' if !word_byte(prev) => {
                        let mut j = i + 1;
                        while j < b.len()
                            && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] >= 0x80)
                        {
                            j += 1;
                        }
                        if j < b.len() && b[j] == b'$' && !b[i + 1].is_ascii_digit() {
                            self.state = Quote::Dollar(line[i..=j].to_owned());
                            i = j;
                        }
                    }
                    b'-' if b.get(i + 1) == Some(&b'-') => return None,
                    b'/' if b.get(i + 1) == Some(&b'*') => {
                        self.state = Quote::Block(1);
                        i += 1;
                    }
                    b';' => return Some(i + 1),
                    _ => {}
                },
                Quote::Single { escapes } => {
                    if *escapes && c == b'\\' {
                        i += 1;
                    } else if c == b'\'' {
                        if b.get(i + 1) == Some(&b'\'') {
                            i += 1;
                        } else {
                            self.state = Quote::None;
                        }
                    }
                }
                Quote::Double => {
                    if c == b'"' {
                        if b.get(i + 1) == Some(&b'"') {
                            i += 1;
                        } else {
                            self.state = Quote::None;
                        }
                    }
                }
                Quote::Dollar(tag) => {
                    if line[i..].starts_with(tag.as_str()) {
                        i += tag.len() - 1;
                        self.state = Quote::None;
                    }
                }
                Quote::Block(depth) => {
                    if c == b'/' && b.get(i + 1) == Some(&b'*') {
                        *depth += 1;
                        i += 1;
                    } else if c == b'*' && b.get(i + 1) == Some(&b'/') {
                        *depth -= 1;
                        i += 1;
                        if *depth == 0 {
                            self.state = Quote::None;
                        }
                    }
                }
            }
            i += 1;
        }
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Plain,
    Copy,
}
const VERBS: [&str; 7] = [
    "SET", "SELECT", "CREATE", "ALTER", "INSERT", "COMMENT", "SECURITY",
];
fn unsupported() -> Error {
    Error::new("The archive contains an unsupported top-level SQL statement.")
}
fn identifier(word: &str) -> bool {
    let quoted = word.len() >= 2 && word.starts_with('"') && word.ends_with('"');
    let mut chars = word.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    quoted || plain
}
/// Refuses a statement that would change how PostgreSQL reads the statements after
/// it. Both lexers here assume `standard_conforming_strings` is on and the text is
/// UTF-8, and DataStratum's pg_dump writes exactly those settings.
fn parsing_settings(words: &[&str]) -> Result<()> {
    let changed = || {
        Error::new(
            "The archive changes standard_conforming_strings or client_encoding, which a restore does not accept.",
        )
    };
    let bare = |word: &str| word.trim_matches('"').to_ascii_lowercase();
    let unquote = |word: &str| {
        (word.len() >= 2 && word.starts_with('\'') && word.ends_with('\''))
            .then(|| word[1..word.len() - 1].to_ascii_lowercase())
    };
    if words[0].eq_ignore_ascii_case("SET") {
        let mut rest = &words[1..];
        if rest
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case("SESSION") || w.eq_ignore_ascii_case("LOCAL"))
        {
            rest = &rest[1..];
        }
        let name = rest.first().map(|w| bare(w)).unwrap_or_default();
        let mut value = &rest[1.min(rest.len())..];
        if value
            .first()
            .is_some_and(|w| *w == "=" || w.eq_ignore_ascii_case("TO"))
        {
            value = &value[1..];
        }
        let one = |allowed: &[&str]| matches!(value, [v, ";"] if allowed.contains(&unquote(v).unwrap_or_else(|| v.to_ascii_lowercase()).as_str()));
        match name.as_str() {
            "standard_conforming_strings" if !one(&["on", "true"]) => return Err(changed()),
            "client_encoding" | "names" if !one(&["utf8"]) => return Err(changed()),
            _ => {}
        }
    }
    // pg_dump calls set_config only with a literal setting name, such as search_path.
    for (i, word) in words.iter().enumerate() {
        if bare(word) == "set_config" && words.get(i + 1) == Some(&"(") {
            match words.get(i + 2).and_then(|w| unquote(w)) {
                Some(name)
                    if name != "standard_conforming_strings" && name != "client_encoding" => {}
                _ => return Err(changed()),
            }
        }
    }
    Ok(())
}

/// Admits one decoded statement under the rules of ADR-016: no lexer error, one
/// terminating semicolon, no client command, and an allowed first word or the
/// exact form `COPY name [(columns)] FROM stdin;`.
fn admit(sql: &str) -> Result<Kind> {
    let tokens = pgtk_sql::lex(sql);
    if tokens.errors().next().is_some() {
        return Err(Error::new(
            "This archive requires SQL outside the decoder's supported dialect.",
        ));
    }
    let words: Vec<&str> = tokens
        .tokens()
        .map(|token| &sql[token.span().range()])
        .collect();
    if words.iter().any(|word| word.starts_with('\\')) {
        return Err(Error::new(
            "Client commands cannot be applied in this restore.",
        ));
    }
    if words.iter().filter(|word| **word == ";").count() != 1 || words.last() != Some(&";") {
        return Err(unsupported());
    }
    let first = words[0];
    if VERBS.iter().any(|verb| verb.eq_ignore_ascii_case(first)) {
        parsing_settings(&words)?;
        return Ok(Kind::Plain);
    }
    if !first.eq_ignore_ascii_case("COPY") {
        return Err(unsupported());
    }
    // COPY name [. name] [(column [, column]...)] FROM stdin ;
    let mut rest = &words[1..];
    let mut take = |expected: &dyn Fn(&str) -> bool| match rest.split_first() {
        Some((word, tail)) if expected(word) => {
            rest = tail;
            true
        }
        _ => false,
    };
    if !take(&identifier) {
        return Err(unsupported());
    }
    if take(&|w| w == ".") && !take(&identifier) {
        return Err(unsupported());
    }
    if take(&|w| w == "(") {
        loop {
            if !take(&identifier) {
                return Err(unsupported());
            }
            if take(&|w| w == ")") {
                break;
            }
            if !take(&|w| w == ",") {
                return Err(unsupported());
            }
        }
    }
    if take(&|w| w.eq_ignore_ascii_case("FROM"))
        && take(&|w| w.eq_ignore_ascii_case("stdin"))
        && take(&|w| w == ";")
        && rest.is_empty()
    {
        Ok(Kind::Copy)
    } else {
        Err(unsupported())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_verbs_and_a_plain_copy_from_the_client_are_admitted() {
        for sql in [
            "SET statement_timeout = 0;",
            "SELECT pg_catalog.set_config('search_path', '', false);",
            "CREATE TABLE \"Order;Desk\".t (id bigint);",
            "INSERT INTO t VALUES (1, 'a;b');",
            "CREATE FUNCTION f() RETURNS int AS $body$ SELECT 1; $body$ LANGUAGE sql;",
        ] {
            assert_eq!(admit(sql).unwrap(), Kind::Plain, "{sql}");
        }
        for sql in [
            "COPY public.t (id, name) FROM stdin;",
            "COPY \"Order;Desk\".\"cust omers\" (\"id\", \"from\") FROM STDIN;",
            "copy t from stdin;",
        ] {
            assert_eq!(admit(sql).unwrap(), Kind::Copy, "{sql}");
        }
        for sql in [
            "COPY t FROM '/etc/passwd';",
            "COPY t FROM PROGRAM 'id';",
            "COPY t TO stdout;",
            "COPY t FROM stdin WITH (FORMAT binary);",
            "COPY t FROM stdin WHERE id > 0;",
            "COPY (SELECT 1) TO stdout;",
            "COPY t () FROM stdin;",
            "COPY a.b.c FROM stdin;",
            "DROP TABLE t;",
            "DO $$ BEGIN END $$;",
            "SELECT 1; SELECT 2;",
            "SELECT 1",
            "\\! id",
            "SELECT 1; \\! id;",
            "SELECT 'unterminated;",
        ] {
            assert!(admit(sql).is_err(), "{sql}");
        }
    }

    #[test]
    fn settings_that_change_how_later_statements_are_read_are_refused() {
        for sql in [
            "SET standard_conforming_strings = on;",
            "SET client_encoding = 'UTF8';",
            "SET search_path = public;",
            "SELECT pg_catalog.set_config('search_path', '', false);",
            "CREATE FUNCTION f() RETURNS int SET client_encoding = 'SJIS' AS $$ SELECT 1 $$ LANGUAGE sql;",
        ] {
            assert_eq!(admit(sql).unwrap(), Kind::Plain, "{sql}");
        }
        for sql in [
            "SET standard_conforming_strings = off;",
            "SET standard_conforming_strings TO 'off';",
            "SET SESSION standard_conforming_strings TO DEFAULT;",
            "SET LOCAL \"standard_conforming_strings\" = false;",
            "SET client_encoding = 'SJIS';",
            "SET client_encoding TO DEFAULT;",
            "SET NAMES 'BIG5';",
            "SELECT pg_catalog.set_config('standard_conforming_strings', 'off', false);",
            "SELECT set_config('CLIENT_ENCODING', 'GBK', true);",
            "SELECT set_config(lower('STANDARD_CONFORMING_STRINGS'), 'off', false);",
        ] {
            let error = admit(sql).unwrap_err();
            assert!(
                error.message.contains("standard_conforming_strings"),
                "{sql}"
            );
        }
    }

    #[test]
    fn the_scanner_ends_statements_outside_quotes_comments_and_dollar_bodies() {
        let mut s = Scanner::default();
        assert_eq!(s.feed("SELECT 'a;b' -- c;\n"), None);
        assert_eq!(s.feed(";\n"), Some(1));
        let mut s = Scanner::default();
        assert_eq!(s.feed("CREATE FUNCTION f() AS $x$\n"), None);
        assert_eq!(s.feed("  SELECT 1; $y$ ;\n"), None);
        assert_eq!(s.feed("$x$ LANGUAGE sql; SET a = 1;\n"), Some(17));
        for line in [
            "SELECT E'it\\'s;' /* a /* b; */ c; */, \"x;\"\"y\";",
            "SELECT $1, a$b$c, 'it''s;', $$;$$;",
        ] {
            assert_eq!(Scanner::default().feed(line), Some(line.len()), "{line}");
        }
    }

    async fn items(text: &str) -> Result<Vec<Item>> {
        let stop = AtomicBool::new(false);
        let report = |_: &Progress| {};
        let meter = Meter::new(Step::Checking, &stop, &report);
        let mut d = Decoder::new(text.as_bytes(), "k", meter);
        let mut out = Vec::new();
        loop {
            match d.next().await? {
                Item::End => return Ok(out),
                item => out.push(item),
            }
        }
    }

    #[tokio::test]
    async fn a_decoded_archive_streams_statements_and_copy_data_inside_its_wrapper() {
        let archive = "--\n-- dump\n--\n\n\\restrict k\n\nSET a = 1;\nSELECT 'x\n;y'; -- c\nCOPY s.t (a, b) FROM stdin;\n1\t\\\\.\n2\tlong\n\\.\n\nCREATE TABLE u (\n  id int\n);\n\n\\unrestrict k\n\n-- done\n";
        let got = items(archive).await.unwrap();
        assert_eq!(
            got,
            vec![
                Item::Sql("SET a = 1;".into()),
                Item::Sql("SELECT 'x\n;y';".into()),
                Item::Copy("COPY s.t (a, b) FROM stdin;".into()),
                Item::Data(Bytes::from_static(b"1\t\\\\.\n")),
                Item::Data(Bytes::from_static(b"2\tlong\n")),
                Item::CopyEnd,
                Item::Sql("CREATE TABLE u (\n  id int\n);".into()),
            ]
        );
        for bad in [
            "SET a = 1;\n\\restrict k\n\\unrestrict k\n",
            "\\restrict other\n\\unrestrict other\n",
            "\\restrict k\nSET a = 1;\n",
            "\\restrict k\nSET a = 1;\n\\unrestrict k\nSET b = 2;\n",
            "\\restrict k\n\\connect other\n\\unrestrict k\n",
            "\\restrict k\nSET a = 1\n\\unrestrict k\n",
            "\\restrict k\nCOPY t FROM stdin;\n1\n",
            "\\restrict k\nCOPY t FROM stdin; SELECT 1;\n\\.\n\\unrestrict k\n",
            "\\restrict k\nDROP TABLE t;\n\\unrestrict k\n",
            "-- \\restrict k\nSET a = 1;\n\\unrestrict k\n",
            // An end marker inside a data line, and an escaped newline.
            "\\restrict k\nCOPY t FROM stdin;\n1\\.\n2\n\\.\n\\unrestrict k\n",
            "\\restrict k\nCOPY t FROM stdin;\n1\t\\.\n\\.\n\\unrestrict k\n",
            "\\restrict k\nCOPY t FROM stdin;\n1\\\n\\.\n\\unrestrict k\n",
        ] {
            assert!(items(bad).await.is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn an_end_marker_split_across_data_pieces_is_still_refused() {
        // A line longer than one piece, with its backslash at the end of the first.
        let line = format!("{}\\.tail\n", "a".repeat(CHUNK - 1));
        let archive = format!("\\restrict k\nCOPY t FROM stdin;\n{line}\\.\n\\unrestrict k\n");
        let error = items(&archive).await.unwrap_err();
        assert!(error.message.contains("end marker"), "{}", error.message);
    }

    #[tokio::test]
    async fn a_statement_with_too_many_tokens_is_refused_before_it_is_lexed() {
        let fits = format!("SELECT {}1;", "1,".repeat(TOKEN_LIMIT / 2 - 2));
        let archive = format!("\\restrict k\n{fits}\n\\unrestrict k\n");
        assert_eq!(items(&archive).await.unwrap().len(), 1);
        let over = format!("SELECT {}1;", "1,".repeat(TOKEN_LIMIT / 2 + 1));
        let archive = format!("\\restrict k\n{over}\n\\unrestrict k\n");
        let error = items(&archive).await.unwrap_err();
        assert!(error.message.contains("tokens"), "{}", error.message);
        // A dollar-quoted body is one token, however long.
        let body = format!(
            "CREATE FUNCTION f() RETURNS int AS $b$ SELECT {}1 $b$ LANGUAGE sql;",
            "1,".repeat(TOKEN_LIMIT)
        );
        let archive = format!("\\restrict k\n{body}\n\\unrestrict k\n");
        assert_eq!(items(&archive).await.unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unattended_read_fails_after_the_stall_period_without_data() {
        let stop = AtomicBool::new(false);
        let (mut quiet, _writer) = tokio::io::duplex(64);
        let mut buf = [0; 16];
        let mut meter =
            Meter::new(Step::Dumping, &stop, &no_progress).stall_after(Some(UNATTENDED_STALL));
        let started = Instant::now();
        let error = meter.read(&mut quiet, &mut buf).await.unwrap_err();
        assert!(error.message.contains("30 minutes"), "{}", error.message);
        assert!(started.elapsed() >= UNATTENDED_STALL);
        // Without the rule, the same wait only reports that the utility is idle.
        let seen = std::sync::Mutex::new(None);
        let report = |p: &Progress| *seen.lock().unwrap() = p.idle;
        let mut meter = Meter::new(Step::Dumping, &stop, &report);
        let read = meter.read(&mut quiet, &mut buf);
        assert!(
            tokio::time::timeout(UNATTENDED_STALL * 2, read)
                .await
                .is_err()
        );
        assert!(seen.lock().unwrap().is_some_and(|idle| idle >= STALL));
    }
}
