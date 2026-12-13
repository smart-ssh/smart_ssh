//! `$` forms, substitutions, backticks and arithmetic.

use super::list::Closer;
use super::word::{part, push_literal};
use super::{Lexer, Res};
use crate::dialect::Dialect;
use crate::span::Span;
use crate::token::{LexError, ParamOp, ParamOpKind, ParamPrefix, Parameter, PartKind, WordPart};

/// Where a `$` stands; decides which forms start a quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ctx {
    /// A word outside quotes.
    Unquoted,
    /// Inside double quotes or an arithmetic expression: `$'` and `$"` are
    /// text.
    Quoted,
    /// An unquoted here-document body. `$'` is text for bash, but other
    /// shells differ, so it is refused.
    HereDoc,
    /// The argument of `${…}` outside double quotes.
    ParamUnquoted,
    /// The argument of `${…}` inside double quotes. bash reads `$'…'` there
    /// (`extquote`).
    ParamQuoted,
}

/// How a single quote inside double-quoted `${…}` is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SingleQuote {
    /// It quotes (after `#`, `%`, `/`).
    Quotes,
    /// The shells disagree where the expansion ends: refuse it.
    Refuse,
}

impl Ctx {
    fn quoted(self) -> bool {
        matches!(self, Ctx::Quoted | Ctx::HereDoc | Ctx::ParamQuoted)
    }
}

impl Lexer<'_> {
    /// Reads the `$` at the cursor and what it starts, appending the part
    /// (a lone `$` is literal text).
    pub(super) fn dollar(&mut self, ctx: Ctx, parts: &mut Vec<WordPart>) -> Res<()> {
        let start = self.pos;
        let next = self.peek_at(1);
        if next == Some(b'\\') && self.peek_at(2) == Some(b'\n') {
            // The shell removes `\<newline>` first: `$\<newline>(` is `$(`.
            return Err(LexError::LineContinuation);
        }
        let read = match next {
            Some(b'(') if self.peek_at(2) == Some(b'(') => self.arithmetic_or_substitution()?,
            Some(b'(') => self.command_substitution()?,
            Some(b'{') => self.nested(|lexer| lexer.braced_expansion(ctx))?,
            Some(b'[') => self.arithmetic_bracket()?,
            // DIALECT: only bash reads `$'…'` inside `"${…}"` (`extquote`);
            // elsewhere the shells disagree about where it ends.
            Some(b'\'') if matches!(ctx, Ctx::HereDoc | Ctx::ParamQuoted) => {
                return Err(LexError::AmbiguousConstruct)
            }
            Some(b'\'') if ctx != Ctx::Quoted => self.ansi_c_quoted()?,
            Some(b'"') if matches!(ctx, Ctx::Unquoted | Ctx::ParamUnquoted) => {
                self.nested(|lexer| lexer.double_quoted(true))?
            }
            Some(b) if b.is_ascii_alphabetic() || b == b'_' => {
                self.bump();
                let name = self.pos;
                while self
                    .peek()
                    .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    self.bump();
                }
                self.refuse_continuation_before(|b| b.is_ascii_alphanumeric() || b == b'_')?;
                self.simple_parameter(start, name)
            }
            Some(b)
                if b.is_ascii_digit()
                    || matches!(b, b'@' | b'*' | b'#' | b'?' | b'-' | b'$' | b'!') =>
            {
                self.bump();
                let name = self.pos;
                self.bump();
                self.simple_parameter(start, name)
            }
            _ => {
                self.bump();
                push_literal(parts, start, self.pos);
                return Ok(());
            }
        };
        parts.push(read);
        Ok(())
    }

    fn simple_parameter(&self, start: usize, name: usize) -> WordPart {
        part(
            PartKind::Parameter(Parameter {
                braced: false,
                prefix: ParamPrefix::None,
                name: Span::new(name, self.pos),
                subscript: None,
                op: None,
                arg: Vec::new(),
            }),
            start,
            self.pos,
        )
    }

    // ---- substitutions -------------------------------------------------------

    /// `$(…)`: the tokens inside, in the same pass.
    fn command_substitution(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump_n(2);
        self.refuse_continuation_before(|b| b == b'(')?;
        let tokens = self.nested(|lexer| lexer.list(Closer::Paren))?;
        Ok(part(PartKind::CommandSubstitution(tokens), start, self.pos))
    }

    /// `<(…)` and `>(…)`, the cursor on `<` or `>`.
    pub(super) fn process_substitution(&mut self) -> Res<WordPart> {
        let start = self.pos;
        let input = self.bump() == Some(b'<');
        self.bump();
        let tokens = self.nested(|lexer| lexer.list(Closer::Paren))?;
        Ok(part(
            PartKind::ProcessSubstitution { input, tokens },
            start,
            self.pos,
        ))
    }

    /// `` `…` ``. The shell finds the closing backtick first (a backslash
    /// escapes the next character), then reads the text inside as a command
    /// list; so the text is read a second time here, bounded to that range.
    /// A backslash inside is refused ([`LexError::EscapedBackticks`]): the
    /// shell removes it before reading, which the spans cannot express.
    pub(super) fn backticks(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump();
        let inner_start = self.pos;
        let mut has_escape = false;
        loop {
            match self.bump() {
                None => return Err(LexError::UnterminatedBackticks),
                Some(b'`') => break,
                Some(b'\\') => {
                    has_escape = true;
                    if self.bump().is_none() {
                        return Err(LexError::UnterminatedBackticks);
                    }
                }
                Some(_) => {}
            }
        }
        if has_escape {
            return Err(LexError::EscapedBackticks);
        }
        let after = self.pos;
        let tokens = self.nested(|lexer| {
            lexer.reread(inner_start, after - 1, after, |lexer| {
                lexer.list(Closer::Backticks)
            })
        })?;
        Ok(part(PartKind::Backticks(tokens), start, self.pos))
    }

    // ---- arithmetic -------------------------------------------------------------

    /// `$((`: arithmetic if the matching `))` follows, otherwise `$(` and a
    /// subshell. The attempt is read again as a command substitution when it
    /// fails. The work of failed attempts is charged to a budget of the input
    /// length; when it is used up the input is refused, never read the other
    /// way, so the reading of one `$((` does not depend on what came before it.
    fn arithmetic_or_substitution(&mut self) -> Res<WordPart> {
        let start = self.pos;
        let work_before = self.work;
        let attempt = self.nested(|lexer| {
            lexer.bump_n(3);
            let parts = lexer.arithmetic_body(false)?;
            lexer.bump_n(2);
            Ok(parts)
        });
        match attempt {
            Ok(parts) => return Ok(part(PartKind::Arithmetic(parts), start, self.pos)),
            Err(refusal) if refusal.is_refusal() => return Err(refusal),
            Err(_) => {
                self.wasted += self.work - work_before;
                if self.wasted > self.input.len() {
                    return Err(LexError::WorkBudget);
                }
                self.rewind(start);
            }
        }
        self.command_substitution()
    }

    /// `$[…]`.
    fn arithmetic_bracket(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump_n(2);
        let parts = self.nested(|lexer| lexer.arithmetic_body(true))?;
        self.bump();
        Ok(part(PartKind::ArithmeticBracket(parts), start, self.pos))
    }

    /// The expression up to the `))` (or `]`) that ends it; the cursor stays
    /// on it. Parentheses (brackets) nest and quotes protect them.
    pub(super) fn arithmetic_body(&mut self, bracket: bool) -> Res<Vec<WordPart>> {
        let (open, close) = if bracket { (b'[', b']') } else { (b'(', b')') };
        let mut parts = Vec::new();
        let mut depth = 0usize;
        loop {
            let Some(byte) = self.peek() else {
                return Err(LexError::UnterminatedArithmetic);
            };
            let at = self.pos;
            match byte {
                _ if byte == close && depth > 0 => {
                    depth -= 1;
                    self.bump();
                    push_literal(&mut parts, at, self.pos);
                }
                _ if byte == close && !bracket && self.peek_at(1) == Some(b'\\') => {
                    // `)\<newline>)` is `))` for the shell.
                    self.bump();
                    self.refuse_continuation_before(|b| b == b')')?;
                    return Err(LexError::UnterminatedArithmetic);
                }
                _ if byte == close && (bracket || self.peek_at(1) == Some(b')')) => {
                    return Ok(parts);
                }
                _ if byte == close => return Err(LexError::UnterminatedArithmetic),
                _ if byte == open => {
                    depth += 1;
                    self.bump();
                    push_literal(&mut parts, at, self.pos);
                }
                b'\\' => parts.push(self.escape()?),
                b'"' => parts.push(self.double_quoted(false)?),
                b'`' => parts.push(self.backticks()?),
                b'$' => self.dollar(Ctx::Quoted, &mut parts)?,
                // The shells pair single quotes in an expression to find its
                // end, or reject them; the tokenizer does not tell which.
                b'\'' => return Err(LexError::AmbiguousConstruct),
                _ => {
                    self.bump();
                    while self.peek().is_some_and(|b| {
                        !matches!(
                            b,
                            b'\\' | b'"' | b'`' | b'$' | b'\'' | b'(' | b')' | b'[' | b']'
                        )
                    }) {
                        self.bump();
                    }
                    push_literal(&mut parts, at, self.pos);
                }
            }
        }
    }

    // ---- ${…} ----------------------------------------------------------------------

    /// `${…}`: a parameter expansion or, when a blank or `|` follows the
    /// brace, a function substitution.
    fn braced_expansion(&mut self, ctx: Ctx) -> Res<WordPart> {
        let start = self.pos;
        self.bump_n(2);
        // DIALECT: function substitutions are bash 5.3 only; other shells read
        // `${ ` as a bad substitution.
        if self.dialects.contains(Dialect::Bash)
            && matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'|'))
        {
            let reply = self.bump_if(b'|');
            let tokens = self.list(Closer::Brace)?;
            return Ok(part(
                PartKind::FunctionSubstitution { reply, tokens },
                start,
                self.pos,
            ));
        }
        let mut prefix = ParamPrefix::None;
        if let Some(marker @ (b'#' | b'!')) = self.peek() {
            let indirect = marker == b'!';
            if self
                .name_end(1)
                .is_some_and(|end| self.is_operator_at(end, indirect))
            {
                self.bump();
                prefix = if indirect {
                    ParamPrefix::Indirect
                } else {
                    ParamPrefix::Length
                };
            }
        }
        let name_start = self.pos;
        let Some(name_end) = self.name_end(0) else {
            return Err(LexError::InvalidParameter);
        };
        if !self.is_operator_at(name_end, prefix == ParamPrefix::Indirect) {
            return Err(LexError::InvalidParameter);
        }
        self.bump_n(name_end);
        let name = Span::new(name_start, self.pos);
        let arg_ctx = if ctx.quoted() {
            Ctx::ParamQuoted
        } else {
            Ctx::ParamUnquoted
        };
        let subscript = if self.bump_if(b'[') {
            let parts = self.parameter_argument(b']', arg_ctx, SingleQuote::Refuse)?;
            self.bump();
            Some(parts)
        } else {
            None
        };
        let op = self.parameter_operator(prefix == ParamPrefix::Indirect);
        let arg = if self.peek() == Some(b'}') {
            Vec::new()
        } else if let Some(op) = op {
            // After a trim or replace operator a single quote quotes the
            // pattern in every shell; after the others the shells disagree
            // about where the expansion ends.
            let single = match op.kind {
                ParamOpKind::TrimPrefix | ParamOpKind::TrimSuffix | ParamOpKind::Replace => {
                    SingleQuote::Quotes
                }
                _ => SingleQuote::Refuse,
            };
            self.parameter_argument(b'}', arg_ctx, single)?
        } else {
            return Err(LexError::InvalidParameter);
        };
        self.bump();
        Ok(part(
            PartKind::Parameter(Parameter {
                braced: true,
                prefix,
                name,
                subscript,
                op,
                arg,
            }),
            start,
            self.pos,
        ))
    }

    /// The offset from the cursor just after the name, positional or special
    /// parameter that starts at `ahead`, or `None` when none starts there.
    fn name_end(&self, ahead: usize) -> Option<usize> {
        let first = self.peek_at(ahead)?;
        let run = |predicate: fn(u8) -> bool| {
            let mut at = ahead;
            while self.peek_at(at).is_some_and(predicate) {
                at += 1;
            }
            at
        };
        if first.is_ascii_alphabetic() || first == b'_' {
            Some(run(|b| b.is_ascii_alphanumeric() || b == b'_'))
        } else if first.is_ascii_digit() {
            Some(run(|b| b.is_ascii_digit()))
        } else if matches!(first, b'@' | b'*' | b'#' | b'?' | b'-' | b'$' | b'!') {
            Some(ahead + 1)
        } else {
            None
        }
    }

    /// Whether what follows a name is `}`, a subscript or an operator bash
    /// accepts.
    fn is_operator_at(&self, ahead: usize, indirect: bool) -> bool {
        self.peek_at(ahead).is_some_and(|b| {
            matches!(
                b,
                b'}' | b'['
                    | b':'
                    | b'-'
                    | b'='
                    | b'?'
                    | b'+'
                    | b'#'
                    | b'%'
                    | b'/'
                    | b'^'
                    | b','
                    | b'@'
            ) || (indirect && b == b'*')
        })
    }

    /// The operator after the name (and subscript), consumed.
    fn parameter_operator(&mut self, indirect: bool) -> Option<ParamOp> {
        let start = self.pos;
        let first = self.peek()?;
        let second = self.peek_at(1);
        let (kind, len) = match (first, second) {
            (b':', Some(b'-')) => (ParamOpKind::UseDefault, 2),
            (b':', Some(b'=')) => (ParamOpKind::AssignDefault, 2),
            (b':', Some(b'?')) => (ParamOpKind::ErrorIfUnset, 2),
            (b':', Some(b'+')) => (ParamOpKind::UseAlternative, 2),
            (b':', _) => (ParamOpKind::Substring, 1),
            (b'-', _) => (ParamOpKind::UseDefault, 1),
            (b'=', _) => (ParamOpKind::AssignDefault, 1),
            (b'?', _) => (ParamOpKind::ErrorIfUnset, 1),
            (b'+', _) => (ParamOpKind::UseAlternative, 1),
            (b'#', Some(b'#')) => (ParamOpKind::TrimPrefix, 2),
            (b'#', _) => (ParamOpKind::TrimPrefix, 1),
            (b'%', Some(b'%')) => (ParamOpKind::TrimSuffix, 2),
            (b'%', _) => (ParamOpKind::TrimSuffix, 1),
            (b'/', Some(b'/' | b'#' | b'%')) => (ParamOpKind::Replace, 2),
            (b'/', _) => (ParamOpKind::Replace, 1),
            (b'^', Some(b'^')) => (ParamOpKind::UpperCase, 2),
            (b'^', _) => (ParamOpKind::UpperCase, 1),
            (b',', Some(b',')) => (ParamOpKind::LowerCase, 2),
            (b',', _) => (ParamOpKind::LowerCase, 1),
            (b'@', Some(b'}')) if indirect => (ParamOpKind::PrefixNames, 1),
            (b'*', _) if indirect => (ParamOpKind::PrefixNames, 1),
            (b'@', Some(letter)) if letter.is_ascii_alphabetic() => (ParamOpKind::Transform, 2),
            (b'@', _) => (ParamOpKind::Transform, 1),
            _ => return None,
        };
        self.bump_n(len);
        Some(ParamOp {
            kind,
            span: Span::new(start, self.pos),
        })
    }

    /// The text of a parameter expansion's argument or subscript up to
    /// `terminator` (not consumed). Quotes nest in it. Inside double quotes a
    /// single quote is read as `single` says; `#` is never a comment.
    pub(super) fn parameter_argument(
        &mut self,
        terminator: u8,
        ctx: Ctx,
        single: SingleQuote,
    ) -> Res<Vec<WordPart>> {
        let mut parts = Vec::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err(LexError::UnterminatedParameter);
            };
            let at = self.pos;
            match byte {
                _ if byte == terminator => return Ok(parts),
                b'\\' if ctx.quoted() => parts.push(self.quoted_escape()?),
                b'\\' => parts.push(self.escape()?),
                b'\'' if !ctx.quoted() => parts.push(self.single_quoted()?),
                b'\'' if single == SingleQuote::Quotes => parts.push(self.single_quoted()?),
                b'\'' => return Err(LexError::AmbiguousConstruct),
                b'"' => parts.push(self.nested(|lexer| lexer.double_quoted(false))?),
                b'`' => parts.push(self.backticks()?),
                b'$' => self.dollar(ctx, &mut parts)?,
                b'<' | b'>' if !ctx.quoted() && self.peek_at(1) == Some(b'(') => {
                    parts.push(self.process_substitution()?);
                }
                _ => {
                    self.bump();
                    while self.peek().is_some_and(|b| {
                        b != terminator
                            && !matches!(b, b'\\' | b'"' | b'`' | b'$' | b'<' | b'>')
                            && b != b'\''
                    }) {
                        self.bump();
                    }
                    push_literal(&mut parts, at, self.pos);
                }
            }
        }
    }
}
