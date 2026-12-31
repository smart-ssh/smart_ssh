//! Here-document delimiters and bodies.

use super::expansion::Ctx;
use super::word::push_literal;
use super::{Lexer, Res, MAX_HEREDOC_DEPTH};
use crate::span::Span;
use crate::token::{HereDocBody, LexError, PartKind, Token, TokenKind, Word, WordPart};

/// The delimiter a word stands for and whether any part of it is quoted
/// (then the body is taken literally). The shell removes quotes and
/// backslashes but expands nothing in the delimiter. Forms whose text the
/// shell computes in ways this function does not (command
/// substitutions and other expansions inside the word, `$'…'` and `$"…"`)
/// are refused.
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
            // DIALECT: dash, zsh, posh and ash compute the text of `$'…'` and
            // `$"…"` differently from bash.
            PartKind::AnsiCQuoted | PartKind::LocaleQuoted(_) | PartKind::Alternative(_) => {
                return Err(LexError::AmbiguousHereDocDelimiter)
            }
            PartKind::DoubleQuoted(inner) => {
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
            | PartKind::CommandSubstitutionTree(_)
            | PartKind::Backticks(_)
            | PartKind::BackticksTree(_)
            | PartKind::ProcessSubstitutionTree { .. }
            | PartKind::FunctionSubstitutionTree { .. }
            | PartKind::Arithmetic(_)
            | PartKind::ProcessSubstitution { .. }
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
            let raw = &self.input[line_start..line_end];
            let raw = if strip_tabs {
                raw.trim_start_matches('\t')
            } else {
                raw
            };
            // The shell removes the continuations of an unquoted body before
            // it compares the line with the delimiter.
            let joined = if quoted {
                std::borrow::Cow::Borrowed(raw)
            } else {
                let joined = raw.replace("\\\n", "");
                // `<<-` strips the tabs of the joined line too, or not,
                // depending on the shell: compare as if it did.
                std::borrow::Cow::Owned(if strip_tabs {
                    joined.trim_start_matches('\t').to_string()
                } else {
                    joined
                })
            };
            let found = joined == delimiter;
            if !found {
                self.refuse_unsafe_body_line(&joined, delimiter, raw.len() != joined.len())?;
            } else if joined != raw {
                return Err(LexError::AmbiguousConstruct);
            }
            self.bump_if(b'\n');
            if found {
                break (line_start, Span::new(line_start, line_end));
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

    /// Inside a nested list or a subshell the shells disagree about where a
    /// body (and with it the list) ends when a body line looks like the end:
    /// it starts with the delimiter without being it, or it holds a closer
    /// (`)`, `}` or a backtick; the innermost list does not matter, since
    /// each can end an enclosing one for some shell). Such a line is refused
    /// inside a nested list (DIALECT: bash ends `$(…)` at `EOF)`, dash and
    /// others read it as body; ksh93 and mksh do the same in a subshell). At
    /// the top level a subshell is assumed once a `(` was read, and only a
    /// `)` counts.
    /// A continued line that contains the delimiter is refused everywhere.
    fn refuse_unsafe_body_line(&self, line: &str, delimiter: &str, continued: bool) -> Res<()> {
        if continued && !delimiter.is_empty() && line.contains(delimiter) {
            return Err(LexError::AmbiguousConstruct);
        }
        // Inside a nested list any closer ends it for some shell, whichever
        // list is the innermost one; at the top level only a `)` counts, and
        // only once a `(` was read.
        let closers: &[char] = match self.closer {
            None if self.in_subshell() => &[')'],
            None => return Ok(()),
            Some(_) => &[')', '}', '`'],
        };
        if line.starts_with(delimiter) || line.contains(closers) {
            return Err(LexError::AmbiguousConstruct);
        }
        Ok(())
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
                b'\\' => self.push_part(&mut parts, Self::quoted_escape)?,
                b'$' => self.dollar(Ctx::HereDoc, &mut parts)?,
                b'`' => self.push_part(&mut parts, Self::backticks)?,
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
