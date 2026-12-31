//! `$` forms, substitutions, backticks and arithmetic.

use super::list::Closer;
use super::word::{part, push_literal};
use super::{Lexer, Res};
use crate::ast::Program;
use crate::dialect::{readings, Divergence, Reading};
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
    /// The argument of `${…}` inside double quotes. Only bash reads `$'…'`
    /// there (`extquote`), so it is refused.
    ParamQuoted,
}

impl Ctx {
    fn quoted(self) -> bool {
        matches!(self, Ctx::Quoted | Ctx::HereDoc | Ctx::ParamQuoted)
    }
}

/// Whether `part` holds no tree of its own.
fn is_text(part: &WordPart) -> bool {
    match &part.kind {
        PartKind::Literal | PartKind::Escape | PartKind::LineContinuation => true,
        PartKind::Parameter(parameter) => parameter.subscript.is_none() && parameter.arg.is_empty(),
        _ => false,
    }
}

/// The extension a `$` before `next` starts in `ctx`, when a shell without it
/// reads the `$` as text.
fn dollar_extension(next: Option<u8>, ctx: Ctx) -> Option<Divergence> {
    let unquoted = matches!(ctx, Ctx::Unquoted | Ctx::ParamUnquoted);
    match next {
        Some(b'\'') if unquoted => Some(Divergence::AnsiCQuote),
        Some(b'"') if unquoted => Some(Divergence::LocaleQuote),
        Some(b'[') => Some(Divergence::BracketArithmetic),
        _ => None,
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
        if let Some(point) = dollar_extension(next, ctx) {
            if self.alternative_quote(point, parts)?
                || self.alternative_bracket(point, ctx, parts)?
            {
                return Ok(());
            }
            if self.variant(point)? == Reading::Plain {
                // Only the `$` is text; what follows is read as usual.
                self.bump();
                push_literal(parts, start, self.pos);
                return Ok(());
            }
        }
        let read = match next {
            Some(b'(') if self.peek_at(2) == Some(b'(') => self.arithmetic()?,
            Some(b'(') => self.command_substitution()?,
            Some(b'{') => self.nested(|lexer| lexer.outside_quotes(|l| l.braced_expansion(ctx)))?,
            // Only bash reads `$[…]` as arithmetic; the parser reads it as
            // such for bash, when no character in it can end a command.
            Some(b'[') if self.parse.is_some() => {
                self.nested(|lexer| lexer.outside_quotes(Lexer::bracket_arithmetic))?
            }
            Some(b'[') => return Err(LexError::AmbiguousConstruct),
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
                self.refuse_continuation_before(|b| {
                    b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii()
                })?;
                if self.peek().is_some_and(|b| !b.is_ascii()) {
                    return Err(LexError::AmbiguousConstruct);
                }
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
            // DIALECT: zsh and ksh93 take letters of the locale in a name;
            // bash reads the `$` and what follows as text.
            Some(b) if !b.is_ascii() => return Err(LexError::AmbiguousConstruct),
            _ => {
                self.bump();
                push_literal(parts, start, self.pos);
                return Ok(());
            }
        };
        parts.push(read);
        Ok(())
    }

    /// `$[…]` ends at the same place for bash and for the shells that read it
    /// as ordinary text when that text is one piece: inside double quotes, or
    /// without blanks and pattern characters. The word then holds both
    /// readings. `false` when there is nothing to do here, or the text holds
    /// anything else (an expansion, a blank that splits the word): the element
    /// is then read per group.
    fn alternative_bracket(
        &mut self,
        point: Divergence,
        ctx: Ctx,
        parts: &mut Vec<WordPart>,
    ) -> Res<bool> {
        if point != Divergence::BracketArithmetic || self.parse.is_none() {
            return Ok(false);
        }
        let groups: Vec<_> = readings(point, self.dialects).collect();
        let quoted = ctx.quoted();
        let text = self.text_from(self.pos + 2);
        let one_piece = text.find(']').is_some_and(|end| {
            text[..end].bytes().all(|b| {
                b.is_ascii_alphanumeric() || b"_+-/%=.".contains(&b) || (quoted && b == b' ')
            })
        });
        if groups.len() < 2 || !one_piece {
            return Ok(false);
        }
        let start = self.pos;
        let extended = self.nested(|lexer| lexer.outside_quotes(Lexer::bracket_arithmetic))?;
        let plain = if quoted {
            vec![part(PartKind::Literal, start, self.pos)]
        } else {
            vec![
                part(PartKind::Literal, start, start + 1),
                part(PartKind::Glob, start + 1, start + 2),
                part(PartKind::Literal, start + 2, self.pos),
            ]
        };
        let branches = groups
            .into_iter()
            .map(|(set, reading)| match reading {
                Reading::Extension => (set, vec![extended.clone()]),
                _ => (set, plain.clone()),
            })
            .collect();
        parts.push(part(PartKind::Alternative(branches), start, self.pos));
        Ok(true)
    }

    /// `$'…'` and `$"…"` end at the same place for the shells with and
    /// without them (unless `$'…'` holds an escaped quote), so where the
    /// dialects disagree the word holds both readings and nothing around it is
    /// read again. `false` when there is nothing to do here: the dialects
    /// agree, the point is another one, the tokenizer runs alone, the quote is
    /// escaped, or a `$"…"` holds an expansion whose tree the two readings would
    /// each have to copy, which doubles with every level of nesting; the element
    /// is then read per group.
    fn alternative_quote(&mut self, point: Divergence, parts: &mut Vec<WordPart>) -> Res<bool> {
        let locale = point == Divergence::LocaleQuote;
        if !(locale || point == Divergence::AnsiCQuote) || self.parse.is_none() {
            return Ok(false);
        }
        let groups: Vec<_> = readings(point, self.dialects).collect();
        if groups.len() < 2 {
            return Ok(false);
        }
        let start = self.pos;
        let dollar = part(PartKind::Literal, start, start + 1);
        let (extended, plain) = if locale {
            let extended = self.nested(|lexer| lexer.double_quoted(true))?;
            let PartKind::LocaleQuoted(inner) = &extended.kind else {
                return Err(LexError::AmbiguousConstruct);
            };
            if !inner.iter().all(is_text) {
                self.pos = start;
                return Ok(false);
            }
            let kind = PartKind::DoubleQuoted(inner.clone());
            let quoted = part(kind, start + 1, self.pos);
            (extended, quoted)
        } else {
            // With an escaped quote only the shells without `$'…'` read on:
            // that needs a branch of its own.
            let Ok(extended) = self.ansi_c_quoted() else {
                self.pos = start;
                return Ok(false);
            };
            let quoted = part(PartKind::SingleQuoted, start + 1, self.pos);
            (extended, quoted)
        };
        let branches = groups
            .into_iter()
            .map(|(set, reading)| {
                let read = match reading {
                    Reading::Extension => vec![extended.clone()],
                    _ => vec![dollar.clone(), plain.clone()],
                };
                (set, read)
            })
            .collect();
        parts.push(part(PartKind::Alternative(branches), start, self.pos));
        Ok(true)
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

    /// `$(…)`: the tokens inside (a `Program` in parser mode), in the same pass.
    fn command_substitution(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump_n(2);
        self.refuse_continuation_before(|b| b == b'(')?;
        if self.parse.is_some() {
            let other_end = self.bash32_substitution_end(start + 1);
            let program = self.nested(|lexer| lexer.memoized(|l| l.list_tree(Closer::Paren)))?;
            self.check_bash32_end(other_end)?;
            let kind = PartKind::CommandSubstitutionTree(program);
            return Ok(part(kind, start, self.pos));
        }
        let tokens = self.nested(|lexer| lexer.list(Closer::Paren))?;
        Ok(part(PartKind::CommandSubstitution(tokens), start, self.pos))
    }

    /// `<(…)` and `>(…)` (a `Program` in parser mode), the cursor on `<` or `>`.
    pub(super) fn process_substitution(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.refused_part(Divergence::ProcessSubstitution)?;
        let input = self.bump() == Some(b'<');
        self.bump();
        if self.parse.is_some() {
            let other_end = self.bash32_substitution_end(start + 1);
            let program = self.nested(|lexer| lexer.memoized(|l| l.list_tree(Closer::Paren)))?;
            self.check_bash32_end(other_end)?;
            let kind = PartKind::ProcessSubstitutionTree { input, program };
            return Ok(part(kind, start, self.pos));
        }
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
    /// In tokenizer-only mode a backslash inside is refused
    /// ([`LexError::EscapedBackticks`]): the shell removes it before reading,
    /// which the spans cannot express. In parser mode the text is unescaped
    /// and parsed by `backticks_tree`, and its spans are mapped back; inside
    /// a here-document body it is refused as well.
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
        let after = self.pos;
        if self.parse.is_some() {
            let program = self.nested(|lexer| {
                lexer.memoized(|l| l.backticks_tree(inner_start, after - 1, has_escape))
            })?;
            let kind = PartKind::BackticksTree(program);
            return Ok(part(kind, start, self.pos));
        }
        if has_escape {
            return Err(LexError::EscapedBackticks);
        }
        let tokens = self.nested(|lexer| {
            lexer.reread(inner_start, after - 1, after, |lexer| {
                lexer.list(Closer::Backticks)
            })
        })?;
        Ok(part(PartKind::Backticks(tokens), start, self.pos))
    }

    /// The commands between two backticks, `from..to` of the input, as a
    /// tree. The shell removes the backslashes before `$`, `` ` ``, `\` (and
    /// `"` inside double quotes) before it reads them, so a text with one is
    /// parsed after that and its spans are mapped back into the input.
    fn backticks_tree(&mut self, from: usize, to: usize, has_escape: bool) -> Res<Program> {
        let after = to + 1;
        if !has_escape {
            return self.reread(from, to, after, |lexer| lexer.list_tree(Closer::Backticks));
        }
        // The shells read the backslashes in a here-document body differently
        // (DIALECT): the text is not read at all.
        if self.heredoc_depth > 0 {
            return Err(LexError::EscapedBackticks);
        }
        // So do they in a parameter expansion inside double quotes: bash
        // keeps the backslash before a `"` there, others remove it (DIALECT).
        if self.nest.quoted_expansion && self.input[from..to].contains("\\\"") {
            return Err(LexError::EscapedBackticks);
        }
        let (text, map) = unescape_backticks(&self.input[from..to], from, self.in_double_quotes)?;
        let mut child = self.child(&text);
        let result = child.list_tree(Closer::Backticks);
        self.work += child.work();
        // A split the list could not hold is the element's around the word.
        if let Some(groups) = child.take_split() {
            self.set_split(groups);
        }
        let mut program = result?;
        crate::ast::walk::map_spans(&mut program, &mut |span| map.map(span));
        Ok(program)
    }

    /// Runs `read` as the shell reads the inside of a parameter expansion, a
    /// subscript or an arithmetic expansion: not as part of the enclosing
    /// double quotes, so a backslash before `"` in backticks stays.
    fn outside_quotes<T>(&mut self, read: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        let saved = std::mem::replace(&mut self.in_double_quotes, false);
        let saved_nest = self.nest;
        self.nest.brace_in_quotes = saved;
        let result = read(self);
        self.in_double_quotes = saved;
        self.nest = saved_nest;
        result
    }

    // ---- arithmetic -------------------------------------------------------------

    /// `$((`: arithmetic. Some shells read `$((` without a matching `))` as
    /// `$(` and a subshell, others refuse it, so an attempt that does not end
    /// in `))` is refused as a whole class and never read the other way
    /// (ADR 0179); the reading of one `$((` cannot depend on what came before.
    fn arithmetic(&mut self) -> Res<WordPart> {
        let start = self.pos;
        let parts = self.nested(|lexer| {
            lexer.outside_quotes(|lexer| {
                lexer.bump_n(3);
                let parts = lexer.arithmetic_body()?;
                lexer.bump_n(2);
                Ok(parts)
            })
        });
        match parts {
            // The value of an expansion in it is evaluated again.
            Ok(parts) if self.hides_code_here(&parts)? => Err(LexError::AmbiguousConstruct),
            Ok(parts) => {
                self.check_arithmetic_fallback(&parts)?;
                Ok(part(PartKind::Arithmetic(parts), start, self.pos))
            }
            Err(LexError::UnterminatedArithmetic) => Err(LexError::AmbiguousConstruct),
            Err(other) => Err(other),
        }
    }

    /// ksh93 can take a `$((` for `$(` and a subshell, and then runs the text
    /// as commands, which the expression does not show. It does so for a `}`
    /// in the unquoted text and for a parenthesis in double quotes, which it
    /// counts: its reading refuses the rest. Nested substitutions are read as
    /// commands, so what stands in them does not matter.
    fn check_arithmetic_fallback(&mut self, parts: &[WordPart]) -> Res<()> {
        if may_be_read_as_commands(parts, self.input, false)
            && self.variant(Divergence::ArithmeticFallback)? == Reading::SyntaxError
        {
            return Err(LexError::AmbiguousConstruct);
        }
        Ok(())
    }

    /// The expression up to the `))` that ends it; the cursor stays on
    /// it. Parentheses nest and quotes protect them.
    pub(super) fn arithmetic_body(&mut self) -> Res<Vec<WordPart>> {
        let (open, close) = (b'(', b')');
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
                _ if byte == close && self.peek_at(1) == Some(b'\\') => {
                    // `)\<newline>)` is `))` for the shell.
                    self.bump();
                    self.refuse_continuation_before(|b| b == b')')?;
                    return Err(LexError::UnterminatedArithmetic);
                }
                _ if byte == close && self.peek_at(1) == Some(b')') => {
                    return Ok(parts);
                }
                _ if byte == close => return Err(LexError::UnterminatedArithmetic),
                _ if byte == open => {
                    depth += 1;
                    self.bump();
                    push_literal(&mut parts, at, self.pos);
                }
                b'\\' => self.push_part(&mut parts, Self::escape)?,
                b'"' => self.push_part(&mut parts, |lexer| lexer.double_quoted(false))?,
                b'`' => self.push_part(&mut parts, Self::backticks)?,
                b'$' => self.dollar(Ctx::Quoted, &mut parts)?,
                // DIALECT: the shells pair single quotes in an expression to
                // find its end, or reject them; the tokenizer does not tell
                // which.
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

    /// `$[…]` (parser mode), the cursor on the `$`. The shells that do not
    /// read it as arithmetic read the text as words, so a character that ends
    /// a command or opens a redirection or group there is refused.
    fn bracket_arithmetic(&mut self) -> Res<WordPart> {
        let start = self.pos;
        self.bump_n(2);
        let mut parts = Vec::new();
        let mut depth = 0usize;
        loop {
            let Some(byte) = self.peek() else {
                return Err(LexError::AmbiguousConstruct);
            };
            let at = self.pos;
            match byte {
                b']' if depth == 0 => break,
                b']' => {
                    depth -= 1;
                    self.bump();
                    push_literal(&mut parts, at, self.pos);
                }
                b'[' => {
                    depth += 1;
                    self.bump();
                    push_literal(&mut parts, at, self.pos);
                }
                b'"' => self.push_part(&mut parts, |lexer| lexer.double_quoted(false))?,
                b'`' => self.push_part(&mut parts, Self::backticks)?,
                b'$' => self.dollar(Ctx::Quoted, &mut parts)?,
                b'\\' | b'\'' | b';' | b'&' | b'|' | b'\n' | b'(' | b')' | b'<' | b'>' => {
                    return Err(LexError::AmbiguousConstruct);
                }
                _ => {
                    self.bump();
                    while self.peek().is_some_and(|b| {
                        !matches!(
                            b,
                            b'\\'
                                | b'"'
                                | b'`'
                                | b'$'
                                | b'\''
                                | b'['
                                | b']'
                                | b';'
                                | b'&'
                                | b'|'
                                | b'\n'
                                | b'('
                                | b')'
                                | b'<'
                                | b'>'
                        )
                    }) {
                        self.bump();
                    }
                    push_literal(&mut parts, at, self.pos);
                }
            }
        }
        self.bump();
        if self.hides_code_here(&parts)? {
            return Err(LexError::AmbiguousConstruct);
        }
        Ok(part(PartKind::Arithmetic(parts), start, self.pos))
    }

    /// `${ …; }` and `${| …; }` (parser mode), the cursor on the blank or
    /// the `|` after the brace. The body is a command list that a `}` at the
    /// start of a command ends. A shell that does not know the form reads a
    /// bad substitution, an opaque node in its branch.
    ///
    /// Not every shell ends it there: ksh93 and mksh can take a `}` that is an
    /// argument or stands at the end of a word, and the shells without the form
    /// look for one without reading the commands. Where another end is
    /// possible, what a shell runs after it is unknown: the reading refuses the
    /// rest.
    fn function_substitution(&mut self, start: usize, quoted: bool) -> Res<WordPart> {
        let refused = self.refused_part(Divergence::FunctionSubstitution)?;
        let reply = self.bump_if(b'|');
        // Scanned before the body is read, so that the scan of the outermost
        // one serves those inside.
        let found = self.unread_end(start + 1);
        let program = self.memoized(|l| l.list_tree(Closer::Brace))?;
        let body = self.input.get(start + 2..self.pos.saturating_sub(1));
        if found != Some(self.pos)
            || body.is_none_or(|body| end_is_uncertain(body, refused && quoted))
        {
            return Err(LexError::AmbiguousConstruct);
        }
        let kind = PartKind::FunctionSubstitutionTree { reply, program };
        Ok(part(kind, start, self.pos))
    }

    // ---- ${…} ----------------------------------------------------------------------

    /// `${…}`: a parameter expansion or, when a blank or `|` follows the
    /// brace, a function substitution (a tree in parser mode, refused when the
    /// tokenizer runs alone).
    fn braced_expansion(&mut self, ctx: Ctx) -> Res<WordPart> {
        let start = self.pos;
        self.bump_n(2);
        // In tokenizer-only mode, function substitutions (`${ cmd; }`,
        // `${| cmd; }`) are refused as a class: bash 5.3, mksh and ksh93 run them, other shells read a bad
        // substitution, and where the body ends differs (a `}` after a
        // compound command or as a word, the first `}` for shells without them).
        // A continuation in between is removed by the shell first.
        self.refuse_continuation_before(|b| matches!(b, b' ' | b'\t' | b'\n' | b'|'))?;
        if matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'|')) {
            if self.parse.is_some() {
                return self.function_substitution(start, ctx.quoted());
            }
            return Err(LexError::AmbiguousConstruct);
        }
        // `outside_quotes` around this restores the nesting.
        self.nest.quoted_expansion |= ctx.quoted();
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
            let parts = self.parameter_argument(b']', arg_ctx)?;
            // An indexed array evaluates the subscript as arithmetic. A shell
            // without arrays, or one that looks for the `}` first, can end the
            // expansion at a `}` in it and run what follows.
            if holds_closing_brace(&parts, self.input) || self.hides_code_here(&parts)? {
                return Err(LexError::AmbiguousConstruct);
            }
            self.bump();
            Some(parts)
        } else {
            None
        };
        let op = self.parameter_operator(prefix == ParamPrefix::Indirect);
        let arg = if self.peek() == Some(b'}') {
            Vec::new()
        } else if op.is_some() {
            self.parameter_argument(b'}', arg_ctx)?
        } else {
            return Err(LexError::InvalidParameter);
        };
        // The offset and length of `${name:offset:length}` are arithmetic.
        if op
            .as_ref()
            .is_some_and(|op| op.kind == ParamOpKind::Substring)
            && self.hides_code_here(&arg)?
        {
            return Err(LexError::AmbiguousConstruct);
        }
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
    /// `terminator` (not consumed). Quotes nest in it. Inside double quotes (or
    /// a here-document body) any single quote is refused, after every
    /// operator: the shells disagree whether it quotes and where the expansion
    /// ends. `#` is never a comment.
    pub(super) fn parameter_argument(&mut self, terminator: u8, ctx: Ctx) -> Res<Vec<WordPart>> {
        let mut parts = Vec::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err(LexError::UnterminatedParameter);
            };
            let at = self.pos;
            match byte {
                _ if byte == terminator => return Ok(parts),
                b'\\' if ctx.quoted() => self.push_part(&mut parts, Self::quoted_escape)?,
                b'\\' => self.push_part(&mut parts, Self::escape)?,
                b'\'' if !ctx.quoted() => self.push_part(&mut parts, Self::single_quoted)?,
                // DIALECT: bash 3.2 and zsh run the substitution inside the
                // single quotes; the other shells quote.
                b'\'' => return Err(LexError::AmbiguousConstruct),
                b'"' => self.push_part(&mut parts, |lexer| {
                    lexer.nested(|lexer| lexer.double_quoted(false))
                })?,
                b'`' => self.push_part(&mut parts, Self::backticks)?,
                b'$' => self.dollar(ctx, &mut parts)?,
                b'<' | b'>' if !ctx.quoted() && self.peek_at(1) == Some(b'(') => {
                    self.push_part(&mut parts, Self::process_substitution)?;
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

/// Maps byte offsets of an unescaped backtick text to the input.
pub(super) struct BacktickMap {
    /// Offset in the input where each byte of the text starts, and one more
    /// entry for the end of the text.
    starts: Vec<usize>,
    /// Offset in the input where each byte of the text ends; entry `i` is the
    /// end of the first `i` bytes.
    ends: Vec<usize>,
}

impl BacktickMap {
    pub(super) fn map(&self, span: Span) -> Span {
        let at =
            |list: &[usize], index: usize| list.get(index).or(list.last()).copied().unwrap_or(0);
        let start = at(&self.starts, span.start);
        if span.end <= span.start {
            return Span::new(start, start);
        }
        Span::new(start, at(&self.ends, span.end).max(start))
    }
}

/// Removes the backslash before `$`, `` ` `` and `\` (and `"` when the
/// backticks stand inside double quotes), as the shell does before it reads
/// the command; `base` is where `content` starts in the input.
fn unescape_backticks(content: &str, base: usize, in_quotes: bool) -> Res<(String, BacktickMap)> {
    let bytes = content.as_bytes();
    let mut text = Vec::with_capacity(bytes.len());
    let mut starts = Vec::with_capacity(bytes.len() + 1);
    let mut ends = vec![base];
    let mut at = 0;
    while at < bytes.len() {
        let escapes = bytes[at] == b'\\'
            && bytes
                .get(at + 1)
                .is_some_and(|b| matches!(b, b'$' | b'`' | b'\\') || (in_quotes && *b == b'"'));
        let (byte, width) = if escapes {
            (bytes[at + 1], 2)
        } else {
            (bytes[at], 1)
        };
        text.push(byte);
        starts.push(base + at);
        ends.push(base + at + width);
        at += width;
    }
    starts.push(base + bytes.len());
    // Only whole characters are copied or replaced by an ASCII byte, so the
    // text is valid UTF-8; if it is not, the text is not read.
    let text = String::from_utf8(text).map_err(|_| LexError::AmbiguousConstruct)?;
    Ok((text, BacktickMap { starts, ends }))
}

/// Whether a `}` of a `${ …}` body may be taken for its end, or missed, by a
/// shell, where [`Lexer::unread_end`] cannot tell: the scan knows no comments
/// and no here-documents, and inside double quotes the shells without the form
/// do not pair quotes the way it does.
fn end_is_uncertain(body: &str, quoted_and_refused: bool) -> bool {
    if quoted_and_refused && body.contains(['\'', '"', '\\', '`', '}', '#']) {
        return true;
    }
    let comment = body.char_indices().any(|(at, c)| {
        c == '#' && body[..at].ends_with([' ', '\t', '\n', ';', '&', '|', '(', ')'])
    });
    body.contains('}') && (comment || body.contains("<<"))
}

/// Whether the text of `parts` outside their expansions holds a `}`.
fn holds_closing_brace(parts: &[WordPart], input: &str) -> bool {
    parts.iter().any(|part| match &part.kind {
        PartKind::DoubleQuoted(inner) | PartKind::LocaleQuoted(inner) => {
            holds_closing_brace(inner, input)
        }
        PartKind::Alternative(readings) => readings
            .iter()
            .any(|(_, read)| holds_closing_brace(read, input)),
        PartKind::Literal
        | PartKind::SingleQuoted
        | PartKind::AnsiCQuoted
        | PartKind::Escape
        | PartKind::BraceExpansion => part
            .span
            .slice(input)
            .is_some_and(|text| text.contains('}')),
        _ => false,
    })
}

/// Whether ksh93 can find another end for an expression made of `parts`, which
/// stand in double quotes when `quoted`.
fn may_be_read_as_commands(parts: &[WordPart], input: &str, quoted: bool) -> bool {
    parts.iter().any(|part| match &part.kind {
        PartKind::Literal => part.span.slice(input).is_none_or(|text| {
            if quoted {
                text.contains(['(', ')'])
            } else {
                text.contains('}')
            }
        }),
        PartKind::DoubleQuoted(inner) | PartKind::LocaleQuoted(inner) => {
            may_be_read_as_commands(inner, input, true)
        }
        PartKind::Alternative(branches) => branches
            .iter()
            .any(|(_, parts)| may_be_read_as_commands(parts, input, quoted)),
        _ => false,
    })
}
