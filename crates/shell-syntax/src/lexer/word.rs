//! Words and their quoted parts.

use super::expansion::Ctx;
use super::{Lexer, Res};
use crate::span::Span;
use crate::token::{LexError, PartKind, Word, WordPart};

/// Bytes that end a word outside quotes.
fn ends_word(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'(' | b')' | b'<' | b'>'
    )
}

/// Bytes that end a run of literal text in a word.
fn ends_literal(byte: u8, brace_depth: usize) -> bool {
    ends_word(byte)
        || matches!(
            byte,
            b'\\' | b'\'' | b'"' | b'`' | b'$' | b'*' | b'?' | b'[' | b'{' | b'}'
        )
        || (byte == b',' && brace_depth > 0)
}

pub(super) fn part(kind: PartKind, start: usize, end: usize) -> WordPart {
    WordPart {
        kind,
        span: Span::new(start, end),
    }
}

/// Appends literal text `start..end`, merged with a directly preceding
/// literal.
pub(super) fn push_literal(parts: &mut Vec<WordPart>, start: usize, end: usize) {
    if let Some(last) = parts.last_mut() {
        if last.kind == PartKind::Literal && last.span.end == start {
            last.span.end = end;
            return;
        }
    }
    parts.push(part(PartKind::Literal, start, end));
}

impl Lexer<'_> {
    /// Reads a word at the cursor. The grammar position does not change how a
    /// word is read; the caller decides what `{` and `}` alone mean.
    pub(super) fn word(&mut self) -> Res<Word> {
        let start = self.pos;
        let mut parts: Vec<WordPart> = Vec::new();
        let mut brace_depth = 0usize;
        while let Some(byte) = self.peek() {
            let at = self.pos;
            match byte {
                b'<' | b'>' if self.peek_at(1) == Some(b'(') => {
                    parts.push(self.process_substitution()?);
                }
                b'(' => {
                    // A group after a part that ends in an extglob prefix,
                    // also an expansion (`$@(`, `$?(`) or a tilde prefix
                    // (`~+(`), and also when line continuations sit between
                    // the prefix and the `(`: the shell joins them.
                    let mut before = parts.len();
                    let mut end = self.pos;
                    while before > 0
                        && parts[before - 1].kind == PartKind::LineContinuation
                        && parts[before - 1].span.end == end
                    {
                        end = parts[before - 1].span.start;
                        before -= 1;
                    }
                    if parts[..before].last().is_some_and(|last| {
                        last.span.end == end
                            && matches!(
                                last.kind,
                                PartKind::Literal
                                    | PartKind::Glob
                                    | PartKind::Parameter(_)
                                    | PartKind::Tilde
                            )
                            && matches!(self.bytes[end - 1], b'?' | b'*' | b'+' | b'@' | b'!')
                    }) {
                        return Err(LexError::AmbiguousConstruct);
                    }
                    break;
                }
                _ if ends_word(byte) => break,
                b'\\' => parts.push(self.escape()?),
                b'\'' => parts.push(self.single_quoted()?),
                b'"' => parts.push(self.double_quoted(false)?),
                b'`' => parts.push(self.backticks()?),
                b'$' => self.dollar(Ctx::Unquoted, &mut parts)?,
                b'~' if parts.is_empty() => parts.push(self.tilde()),
                b'*' | b'?' | b'[' => {
                    self.bump();
                    parts.push(part(PartKind::Glob, at, self.pos));
                    self.refuse_extglob()?;
                }
                b'{' | b'}' | b',' => {
                    if byte == b'{' {
                        brace_depth += 1;
                    } else if byte == b'}' {
                        brace_depth = brace_depth.saturating_sub(1);
                    } else if brace_depth == 0 {
                        self.bump();
                        push_literal(&mut parts, at, self.pos);
                        continue;
                    }
                    self.bump();
                    parts.push(part(PartKind::BraceExpansion, at, self.pos));
                }
                _ => {
                    self.bump();
                    while let Some(next) = self.peek() {
                        if ends_literal(next, brace_depth) {
                            break;
                        }
                        self.bump();
                    }
                    push_literal(&mut parts, at, self.pos);
                    if matches!(self.bytes[self.pos - 1], b'+' | b'@' | b'!') {
                        self.refuse_extglob()?;
                    }
                }
            }
        }
        Ok(Word {
            span: Span::new(start, self.pos),
            parts,
        })
    }

    /// `?(`, `*(`, `+(`, `@(` and `!(` open an extended glob group when
    /// `extglob` is set; the group may hold `)`, `|`, quotes and blanks the
    /// tokenizer would read as operators. Whether it is set is not in the
    /// text, and without it the same text is a syntax error: refuse it.
    fn refuse_extglob(&self) -> Res<()> {
        if self.peek() == Some(b'(') {
            // DIALECT: only bash (and ksh) have extended globs.
            return Err(LexError::AmbiguousConstruct);
        }
        Ok(())
    }

    /// `\x` or a line continuation, outside quotes.
    pub(super) fn escape(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump();
        match self.peek() {
            None => Err(LexError::TrailingBackslash),
            Some(b'\n') => {
                self.bump();
                Ok(part(PartKind::LineContinuation, start, self.pos))
            }
            Some(_) => {
                self.bump();
                Ok(part(PartKind::Escape, start, self.pos))
            }
        }
    }

    /// `~` and the login name after it. Only a tilde prefix when nothing
    /// quoted or expanded follows before the next `/` or the end of the word.
    fn tilde(&mut self) -> WordPart {
        let start = self.pos;
        self.bump();
        while self
            .peek()
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
        {
            self.bump();
        }
        let prefix = self
            .peek()
            .is_none_or(|b| ends_word(b) || matches!(b, b'/' | b':'));
        let kind = if prefix {
            PartKind::Tilde
        } else {
            PartKind::Literal
        };
        part(kind, start, self.pos)
    }

    pub(super) fn single_quoted(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump();
        loop {
            match self.bump() {
                None => return Err(LexError::UnterminatedSingleQuote),
                Some(b'\'') => return Ok(part(PartKind::SingleQuoted, start, self.pos)),
                Some(_) => {}
            }
        }
    }

    /// `$'…'`, the cursor on the `$`. A backslash escapes the next character,
    /// also a quote.
    pub(super) fn ansi_c_quoted(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump_n(2);
        loop {
            match self.bump() {
                None => return Err(LexError::UnterminatedAnsiC),
                Some(b'\'') => return Ok(part(PartKind::AnsiCQuoted, start, self.pos)),
                Some(b'\\') => {
                    if self.bump().is_none() {
                        return Err(LexError::UnterminatedAnsiC);
                    }
                }
                Some(_) => {}
            }
        }
    }

    /// `"…"` (`locale`: `$"…"`), the cursor on the opening quote (the `$`).
    pub(super) fn double_quoted(&mut self, locale: bool) -> Res<WordPart> {
        let start = self.pos;
        self.bump_n(if locale { 2 } else { 1 });
        let mut parts = Vec::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err(LexError::UnterminatedDoubleQuote);
            };
            let at = self.pos;
            match byte {
                b'"' => {
                    self.bump();
                    let kind = if locale {
                        PartKind::LocaleQuoted(parts)
                    } else {
                        PartKind::DoubleQuoted(parts)
                    };
                    return Ok(part(kind, start, self.pos));
                }
                b'\\' => parts.push(self.quoted_escape()?),
                b'$' => self.dollar(Ctx::Quoted, &mut parts)?,
                b'`' => parts.push(self.backticks()?),
                _ => {
                    self.bump();
                    while self
                        .peek()
                        .is_some_and(|b| !matches!(b, b'"' | b'\\' | b'$' | b'`'))
                    {
                        self.bump();
                    }
                    push_literal(&mut parts, at, self.pos);
                }
            }
        }
    }

    /// A backslash inside double quotes (and here-document bodies): it only
    /// escapes `$`, `` ` ``, `"`, `\` and a newline; otherwise it is text.
    pub(super) fn quoted_escape(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump();
        match self.peek() {
            None => Ok(part(PartKind::Literal, start, self.pos)),
            Some(b'\n') => {
                self.bump();
                Ok(part(PartKind::LineContinuation, start, self.pos))
            }
            Some(b'$' | b'`' | b'"' | b'\\') => {
                self.bump();
                Ok(part(PartKind::Escape, start, self.pos))
            }
            Some(_) => Ok(part(PartKind::Literal, start, self.pos)),
        }
    }
}
