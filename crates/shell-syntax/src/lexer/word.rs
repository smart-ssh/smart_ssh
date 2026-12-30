//! Words and their quoted parts.

use super::expansion::Ctx;
use super::{Lexer, Res};
use crate::dialect::{Divergence, Reading};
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
    /// Pushes the part `read` returns. The part is a temporary of this small
    /// frame, not of the caller's: a caller with one temporary per kind of
    /// part has a frame several times larger, and nested expansions recurse
    /// through it (the 256 KB stack test bounds the nesting cap times a
    /// level's frames).
    pub(super) fn push_part(
        &mut self,
        parts: &mut Vec<WordPart>,
        read: impl FnOnce(&mut Self) -> Res<WordPart>,
    ) -> Res<()> {
        parts.push(read(self)?);
        Ok(())
    }

    /// The word read so far (from `start`) is exactly `}`.
    fn at_lone_brace(&self, start: usize) -> bool {
        self.pos == start + 1 && self.input.as_bytes().get(start) == Some(&b'}')
    }

    /// Reads a word at the cursor. The grammar position changes only how a
    /// `(` is read (the start of a command, an extended glob group); the
    /// caller decides what `{` and `}` alone mean.
    pub(super) fn word(&mut self) -> Res<Word> {
        let start = self.pos;
        let mut parts: Vec<WordPart> = Vec::new();
        let mut brace_depth = 0usize;
        while let Some(byte) = self.peek() {
            let at = self.pos;
            match byte {
                b'<' | b'>' if self.peek_at(1) == Some(b'(') => {
                    self.push_part(&mut parts, Self::process_substitution)?;
                }
                b'(' if parts.is_empty() => break,
                b'(' if self.extended_glob_here(start, &parts) => {
                    self.push_part(&mut parts, Self::extended_glob)?;
                }
                // The parser reads `name()` and `name=(…)` at a command start.
                b'(' if self.parse.is_some() && self.position.command_start => break,
                // Glued to word text: see the refusal list in ADR 0179.
                b'(' => return Err(LexError::AmbiguousConstruct),
                _ if ends_word(byte) => break,
                // `"${ a; }"`: the `"` after the closing `}` ends the quotes.
                b'"' if self.nest.brace_in_quotes && self.at_lone_brace(start) => break,
                b'\\' => self.push_part(&mut parts, Self::escape)?,
                b'\'' => self.push_part(&mut parts, Self::single_quoted)?,
                b'"' => self.push_part(&mut parts, |lexer| lexer.double_quoted(false))?,
                b'`' => self.push_part(&mut parts, Self::backticks)?,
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

    /// Whether the `(` at the cursor opens a group like `@(a|b)`: directly
    /// behind an unquoted `?`, `*`, `+`, `@` or `!`, with nothing but plain
    /// pattern text up to the `)`. A lone `!` where a command can start is
    /// left alone: `!(a)` negates a subshell there. Other groups stay
    /// refused.
    fn extended_glob_here(&self, start: usize, parts: &[WordPart]) -> bool {
        let operator = parts.last().is_some_and(|last| {
            matches!(last.kind, PartKind::Literal | PartKind::Glob)
                && last.span.end == self.pos
                && last
                    .span
                    .slice(self.input)
                    .is_some_and(|text| text.ends_with(['?', '*', '+', '@', '!']))
        });
        let negation =
            self.position.command_start && self.input.as_bytes().get(start..self.pos) == Some(b"!");
        // `name()` is left to the parser.
        if !operator || negation || self.parse.is_none() || self.peek_at(1) == Some(b')') {
            return false;
        }
        let mut ahead = 1;
        while let Some(byte) = self.peek_at(ahead) {
            if byte == b')' {
                return true;
            }
            if !(byte.is_ascii_alphanumeric() || b"_.,-/|*?".contains(&byte)) {
                break;
            }
            ahead += 1;
        }
        false
    }

    /// The group [`Lexer::extended_glob_here`] found, the cursor on its `(`.
    fn extended_glob(&mut self) -> Res<WordPart> {
        let start = self.pos;
        let refused = self.variant(Divergence::ExtendedGlob)? == Reading::SyntaxError;
        self.refused |= refused;
        while self.bump().is_some_and(|byte| byte != b')') {}
        Ok(part(PartKind::Glob, start, self.pos))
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

    /// `$'…'`, the cursor on the `$`. A backslash escapes the next character;
    /// a backslash directly before a quote is refused (DIALECT: dash, posh and
    /// ash do not read `$'…'`, so the quote ends the word there, bash reads
    /// it as part of the text).
    pub(super) fn ansi_c_quoted(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump_n(2);
        loop {
            match self.bump() {
                None => return Err(LexError::UnterminatedAnsiC),
                Some(b'\'') => return Ok(part(PartKind::AnsiCQuoted, start, self.pos)),
                Some(b'\\') => match self.bump() {
                    None => return Err(LexError::UnterminatedAnsiC),
                    Some(b'\'') => return Err(LexError::AmbiguousConstruct),
                    Some(_) => {}
                },
                Some(_) => {}
            }
        }
    }

    /// `"…"` (`locale`: `$"…"`), the cursor on the opening quote (the `$`).
    pub(super) fn double_quoted(&mut self, locale: bool) -> Res<WordPart> {
        let saved = std::mem::replace(&mut self.in_double_quotes, true);
        let result = self.double_quoted_inner(locale);
        self.in_double_quotes = saved;
        result
    }

    fn double_quoted_inner(&mut self, locale: bool) -> Res<WordPart> {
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
                b'\\' => self.push_part(&mut parts, Self::quoted_escape)?,
                b'$' => self.dollar(Ctx::Quoted, &mut parts)?,
                b'`' => self.push_part(&mut parts, Self::backticks)?,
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
