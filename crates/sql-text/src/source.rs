use std::ops::Range;

use pgtk_sql::TokenKind;

use crate::{Error, MAX_SQL_BYTES, MAX_STATEMENTS};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    pub kind: TokenKind,
    pub span: Range<usize>,
}

/// Absolute offsets for the discontinuities between bytes, UTF-16 and editor lines.
struct Mark {
    byte: usize,
    units: u32,
    line: u32,
}

pub(crate) struct Source<'a> {
    pub text: &'a str,
    pub tokens: Vec<Token>,
    pub comments: Vec<Range<usize>>,
    marks: Vec<Mark>,
}

impl<'a> Source<'a> {
    pub fn new(text: &'a str) -> Result<Self, Error> {
        if text.len() > MAX_SQL_BYTES {
            return Err(Error::TooLarge);
        }
        if text.contains('\0') {
            return Err(Error::Syntax);
        }
        let lexed = pgtk_sql::lex(text);
        let mut tokens = lexed
            .tokens()
            .map(|t| Token {
                kind: t.kind(),
                span: t.span().range(),
            })
            .collect::<Vec<_>>();
        if lexed.errors().next().is_some() {
            tokens.extend(lexed.errors().map(|t| Token {
                kind: TokenKind::LexicalError,
                span: t.span().range(),
            }));
            tokens.sort_unstable_by_key(|t| t.span.start);
        }
        // Bound the grammar work even when a small draft contains thousands of delimiters.
        if tokens.len() > 32_768 {
            return Err(Error::TooComplex);
        }
        let mut depth = 0usize;
        let mut semicolons = 0;
        let mut end = 0;
        let mut comments = Vec::new();
        for token in &tokens {
            if text[token.span.clone()].starts_with('\\') {
                return Err(Error::ClientScript);
            }
            match token.kind {
                TokenKind::LPAREN | TokenKind::LBRACKET => {
                    depth += 1;
                    if depth > 64 {
                        return Err(Error::TooComplex);
                    }
                }
                TokenKind::RPAREN | TokenKind::RBRACKET => depth = depth.saturating_sub(1),
                TokenKind::SEMI => {
                    semicolons += 1;
                    // Rule actions, SQL routine bodies and empty commands also use semicolons.
                    if semicolons > MAX_STATEMENTS * 4 {
                        return Err(Error::TooComplex);
                    }
                }
                _ => {}
            }
            trivia(text, end..token.span.start, &mut comments)?;
            end = token.span.end;
        }
        trivia(text, end..text.len(), &mut comments)?;

        let mut marks = vec![Mark {
            byte: 0,
            units: 0,
            line: 1,
        }];
        let mut line = 1;
        let mut units = 0;
        for (byte, ch) in text.char_indices() {
            let next = byte + ch.len_utf8();
            units += ch.len_utf16() as u32;
            let newline = ch == '\n' || (ch == '\r' && text.as_bytes().get(next) != Some(&b'\n'));
            if newline {
                line += 1;
            }
            if newline || !ch.is_ascii() {
                marks.push(Mark {
                    byte: next,
                    units,
                    line,
                });
            }
        }
        Ok(Self {
            text,
            tokens,
            comments,
            marks,
        })
    }

    pub fn bytes(&self, start: u32, end: u32) -> Result<Range<usize>, Error> {
        if start > end {
            return Err(Error::InvalidRange);
        }
        Ok(self.byte_at(start)?..self.byte_at(end)?)
    }

    fn byte_at(&self, units: u32) -> Result<usize, Error> {
        let mark = &self.marks[self.marks.partition_point(|m| m.units <= units) - 1];
        let byte = mark
            .byte
            .checked_add((units - mark.units) as usize)
            .ok_or(Error::InvalidRange)?;
        self.text
            .is_char_boundary(byte)
            .then_some(byte)
            .ok_or(Error::InvalidRange)
    }

    pub fn units_at(&self, byte: usize) -> u32 {
        let mark = self.mark(byte);
        mark.units + (byte - mark.byte) as u32
    }

    pub fn line_at(&self, byte: usize) -> u32 {
        self.mark(byte).line
    }

    fn mark(&self, byte: usize) -> &Mark {
        &self.marks[self.marks.partition_point(|m| m.byte <= byte) - 1]
    }

    pub fn tokens_in(&self, span: &Range<usize>) -> &[Token] {
        let first = self.tokens.partition_point(|t| t.span.start < span.start);
        let end = self.tokens.partition_point(|t| t.span.end <= span.end);
        self.tokens.get(first..end).unwrap_or_default()
    }

    /// PostgreSQL 18 rejects a positional number outside int32 in its lexer.
    /// Classify the authored bind key inside the requested scope, before parsing.
    pub fn check_parameter_tokens(&self, span: &Range<usize>) -> Result<(), Error> {
        for token in self.tokens_in(span) {
            if token.kind == TokenKind::LexicalError
                && let Some(rest) = self.text[token.span.start..span.end].strip_prefix('$')
            {
                let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                if digits != 0 && rest[..digits].parse::<u16>().is_err() {
                    return Err(Error::ParameterKey);
                }
            }
        }
        Ok(())
    }

    pub fn safe_cut(&self, byte: usize) -> bool {
        let index = self.tokens.partition_point(|t| t.span.end <= byte);
        let comment = self.comments.partition_point(|c| c.end <= byte);
        self.tokens.get(index).is_none_or(|t| t.span.start >= byte)
            && self.comments.get(comment).is_none_or(|r| r.start >= byte)
    }
}

/// The PostgreSQL lexer owns all SQL token boundaries. Only scan its trivia gaps to
/// retain the exact position and content of comments for selection and formatting.
fn trivia(text: &str, gap: Range<usize>, comments: &mut Vec<Range<usize>>) -> Result<(), Error> {
    let input = text.as_bytes();
    let mut i = gap.start;
    while i < gap.end {
        if input[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if input[i..gap.end].starts_with(b"--") {
            i += 2;
            while i < gap.end && !matches!(input[i], b'\r' | b'\n') {
                i += 1;
            }
        } else if input[i..gap.end].starts_with(b"/*") {
            i += 2;
            let mut depth = 1;
            while i < gap.end && depth > 0 {
                if input[i..gap.end].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if input[i..gap.end].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth != 0 {
                return Err(Error::Syntax);
            }
        } else {
            return Err(Error::Syntax);
        }
        comments.push(start..i);
    }
    Ok(())
}
