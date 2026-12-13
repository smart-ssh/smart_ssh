//! Here-document delimiters and bodies.

use super::expansion::Ctx;
use super::list::Closer;
use super::word::push_literal;
use super::{Lexer, Res, MAX_HEREDOC_DEPTH};
use crate::span::Span;
use crate::token::{HereDocBody, LexError, PartKind, Token, TokenKind, Word, WordPart};

/// The delimiter a word stands for and whether any part of it is quoted
/// (then the body is taken literally). The shell removes quotes and
/// backslashes but expands nothing in the delimiter. Forms whose text the
/// shell computes in ways this function does not (escapes in `$'…'`, command
/// substitutions and other expansions inside the word) are refused.
pub(super) fn delimiter_of(input: &str, word: &Word) -> Res<(String, bool)> {
    let mut text = String::new();
    let mut quoted = false;
    let slice = |span: Span| span.slice(input).unwrap_or("");
    for part in &word.parts {
        match &part.kind {
            PartKind::SingleQuoted => {
                quoted = true;
                let whole = slice(part.span);
                text.push_str(whole.get(1..whole.len().saturating_sub(1)).unwrap_or(""));
            }
            PartKind::AnsiCQuoted => {
                quoted = true;
                let whole = slice(part.span);
                if whole.contains('\\') {
                    return Err(LexError::AmbiguousHereDocDelimiter);
                }
                text.push_str(whole.get(2..whole.len().saturating_sub(1)).unwrap_or(""));
            }
            PartKind::DoubleQuoted(inner) | PartKind::LocaleQuoted(inner) => {
                quoted = true;
                for piece in inner {
                    let raw = slice(piece.span);
                    match piece.kind {
                        PartKind::Escape => text.push_str(raw.get(1..).unwrap_or("")),
                        PartKind::LineContinuation => {}
                        _ if is_substitution(&piece.kind) => {
                            return Err(LexError::AmbiguousHereDocDelimiter)
                        }
                        _ => text.push_str(raw),
                    }
                }
            }
            PartKind::Escape => {
                quoted = true;
                text.push_str(slice(part.span).get(1..).unwrap_or(""));
            }
            PartKind::LineContinuation => {}
            _ if is_substitution(&part.kind) => return Err(LexError::AmbiguousHereDocDelimiter),
            _ => text.push_str(slice(part.span)),
        }
    }
    Ok((text, quoted))
}

/// Parts whose text the shell may replace before it compares the delimiter
/// line (or that hide nested commands): refuse them in a delimiter.
fn is_substitution(kind: &PartKind) -> bool {
    matches!(
        kind,
        PartKind::CommandSubstitution(_)
            | PartKind::Backticks { .. }
            | PartKind::Arithmetic(_)
            | PartKind::ArithmeticBracket(_)
            | PartKind::ProcessSubstitution { .. }
            | PartKind::FunctionSubstitution { .. }
            | PartKind::Parameter(_)
    )
}

impl Lexer<'_> {
    /// Reads the body of a here-document that starts at the cursor: the lines
    /// up to the delimiter line, then (unless the delimiter was quoted) the
    /// expansions in them, read a second time within the body.
    pub(super) fn heredoc_body(
        &mut self,
        delimiter: &str,
        strip_tabs: bool,
        quoted: bool,
    ) -> Res<Token> {
        let start = self.pos;
        let (content_end, delimiter_line) = loop {
            let line_start = self.pos;
            if line_start >= self.limit {
                return Err(LexError::UnterminatedHereDoc);
            }
            self.skip_heredoc_line(quoted);
            let line_end = self.pos;
            let line = &self.input[line_start..line_end];
            let line = if strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            let mut found = line == delimiter;
            // In `$(…)` the shell ends the body at a line that starts with the
            // delimiter and a `)` (`EOF) y`); the `)` closes the substitution.
            // Other lists end differently, so refuse it there.
            let close_paren = if found || delimiter.is_empty() || self.closer.is_none() {
                None
            } else {
                line.strip_prefix(delimiter)
                    .filter(|rest| rest.starts_with(')'))
                    .map(str::len)
            };
            let mut delimiter_end = line_end;
            if let Some(rest) = close_paren {
                if self.closer != Some(Closer::Paren) {
                    return Err(LexError::AmbiguousConstruct);
                }
                delimiter_end = line_end - rest;
                self.rewind(delimiter_end);
                found = true;
            } else {
                self.bump_if(b'\n');
            }
            if found {
                break (line_start, Span::new(line_start, delimiter_end));
            }
        };
        let after = self.pos;
        let parts = if quoted || content_end == start {
            Vec::new()
        } else {
            if self.heredoc_depth >= MAX_HEREDOC_DEPTH {
                return Err(LexError::NestingTooDeep);
            }
            self.heredoc_depth += 1;
            let parts = self.reread(start, content_end, after, |lexer| {
                lexer.heredoc_expansions()
            });
            self.heredoc_depth -= 1;
            parts?
        };
        Ok(Token {
            kind: TokenKind::HereDocBody(HereDocBody {
                content: Span::new(start, content_end),
                delimiter_line,
                delimiter: delimiter.to_string(),
                quoted,
                parts,
            }),
            span: Span::new(start, after),
        })
    }

    /// Consumes a line up to (not including) its newline. In an unquoted body
    /// a backslash before the newline continues the line.
    fn skip_heredoc_line(&mut self, quoted: bool) {
        while let Some(byte) = self.peek() {
            match byte {
                b'\n' => return,
                b'\\' if !quoted => {
                    self.bump();
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// The expansions in an unquoted body (`$…`, backticks, backslash escapes
    /// of `$`, `` ` ``, `\` and newline), bounded to the body.
    fn heredoc_expansions(&mut self) -> Res<Vec<WordPart>> {
        let mut parts = Vec::new();
        while let Some(byte) = self.peek() {
            let at = self.pos;
            match byte {
                b'\\' => parts.push(self.quoted_escape()?),
                b'$' => self.dollar(Ctx::Quoted, &mut parts)?,
                b'`' => parts.push(self.backticks()?),
                _ => {
                    self.bump();
                    while self
                        .peek()
                        .is_some_and(|b| !matches!(b, b'\\' | b'$' | b'`'))
                    {
                        self.bump();
                    }
                    push_literal(&mut parts, at, self.pos);
                }
            }
        }
        Ok(parts)
    }
}
