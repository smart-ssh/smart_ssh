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

/// A portable identifier (`NAME`).
pub(super) fn is_name(text: &[u8]) -> bool {
    text.first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && text.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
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
                    self.refuse_glued_paren(&parts)?;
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
                }
            }
        }
        Ok(Word {
            span: Span::new(start, self.pos),
            parts,
        })
    }

    /// A `(` that ends the word's parts so far. Glued to word text it is
    /// read differently by the shells: an extended glob group (`?(`, `+(`, …
    /// when `extglob` is set, bash and ksh), part of the word (ksh93, zsh), a
    /// glob word (anywhere but at the command position), a compound
    /// assignment (`x=(a)`, bash and ksh) or a subshell. Whether `extglob` is
    /// set is not in the text. An allow-list decides: at the start of a word
    /// the `(` opens a subshell or a pattern, and after a plain name that
    /// starts a command (`f(`, the function definition) it is read by the
    /// parser; any other word text before it (a glob character, an
    /// expansion, a quote, a continuation, an operator character, an
    /// assignment, a name outside the command position) is refused.
    fn refuse_glued_paren(&self, parts: &[WordPart]) -> Res<()> {
        let [only] = parts else {
            return if parts.is_empty() {
                Ok(())
            } else {
                Err(LexError::AmbiguousConstruct)
            };
        };
        if self.position.command_start
            && only.kind == PartKind::Literal
            && only.span.end == self.pos
            && is_name(&self.bytes[only.span.start..only.span.end])
        {
            return Ok(());
        }
        Err(LexError::AmbiguousConstruct)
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
