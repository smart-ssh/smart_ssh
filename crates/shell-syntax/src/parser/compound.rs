//! Compound commands: groups, subshells, `if`, loops, `case`, `[[ … ]]` and
//! arithmetic.

use super::command::is_name;
use super::list::Stop;
use super::{Class, Parse, Parser};
use crate::ast::{
    CaseClause, CaseTerminator, CaseTerminatorKind, Compound, CompoundKind, IfBranch, Program,
};
use crate::dialect::{Divergence, Reading};
use crate::lexer::Mode;
use crate::span::Span;
use crate::token::{hides_arithmetic_code, LexError, Operator, PartKind, Token, TokenKind, Word};

impl Parser<'_, '_> {
    /// A compound command with the redirections after it.
    pub(super) fn compound(&mut self) -> Parse<Compound> {
        let mut compound = self.compound_without_redirects()?;
        compound.redirects = self.trailing_redirects()?;
        if let Some(last) = compound.redirects.last() {
            compound.span.end = last.span.end;
        }
        Ok(compound)
    }

    /// A compound command; the next token starts it. One small frame per
    /// nesting level: the arms are functions of their own, so the recursion
    /// through nested commands stays cheap on the stack.
    pub(super) fn compound_without_redirects(&mut self) -> Parse<Compound> {
        let start = self.next_span().start;
        let kind = match self.look(true) {
            Class::Word(Some("if")) => self.opened(|this| this.if_clause(start)),
            Class::Word(Some(word @ ("while" | "until"))) => {
                self.opened(|this| this.while_clause(word == "until"))
            }
            Class::Word(Some(word @ ("for" | "select"))) => {
                if word == "select" {
                    self.extension_only(Divergence::Select)?;
                }
                self.opened(|this| this.for_clause(word == "select"))
            }
            Class::Word(Some("case")) => self.opened(Self::case_clause),
            Class::Word(Some("[[")) => {
                // After a function name, too.
                self.extension_only(Divergence::DoubleBracket)?;
                self.opened(Self::test_clause)
            }
            Class::Op(Operator::LBrace) => self.opened(Self::brace_clause),
            Class::Op(Operator::LParen) => self.opened(Self::paren_clause),
            _ => return Err(self.fail()),
        }?;
        Ok(Compound {
            span: Span::new(start, self.last_end),
            kind,
            redirects: Vec::new(),
        })
    }

    /// Consumes the opening token and reads the rest one level deeper.
    fn opened(
        &mut self,
        read: impl FnOnce(&mut Self) -> Parse<CompoundKind>,
    ) -> Parse<CompoundKind> {
        self.bump();
        self.nest(read)
    }

    fn brace_clause(&mut self) -> Parse<CompoundKind> {
        let body = self.body(&Stop::RBRACE)?;
        self.expect_op(Operator::RBrace)?;
        Ok(CompoundKind::BraceGroup(body))
    }

    fn expect_word(&mut self, word: &str) -> Parse<()> {
        match self.look(true) {
            Class::Word(Some(found)) if found == word => {
                self.bump();
                Ok(())
            }
            _ => Err(self.fail()),
        }
    }

    fn expect_op(&mut self, op: Operator) -> Parse<()> {
        if self.look(true) == Class::Op(op) {
            self.bump();
            Ok(())
        } else {
            Err(self.fail())
        }
    }

    /// After a `(`: `((expression))` or a subshell.
    fn paren_clause(&mut self) -> Parse<CompoundKind> {
        self.refuse_continued_paren()?;
        if self.paren_follows()
            && self.dialect_reading(Divergence::DoubleParen)? == Reading::Extension
        {
            self.lex.bump_raw();
            let expression = self.arithmetic_expression()?;
            // Only text that cannot be a command is read as arithmetic: bash
            // falls back to two subshells when no `))` closes it, and the shell
            // evaluates a subscript, which can run a command.
            if !is_plain_arithmetic(&expression, self.input)
                || hides_arithmetic_code(&expression.parts, self.input)
            {
                return Err(Self::ambiguous(expression.span));
            }
            return Ok(CompoundKind::Arithmetic(expression));
        }
        let open = self.lex.subshells();
        self.lex.set_subshells(open + 1);
        let body = self.body(&Stop::RPAREN);
        self.lex.set_subshells(open);
        let body = body?;
        self.expect_op(Operator::RParen)?;
        Ok(CompoundKind::Subshell(body))
    }

    /// Whether a `(` follows the consumed token directly (the second one of
    /// `((`, or the one of `!(`). The raw cursor stands right behind that token
    /// only while no token is buffered, so a non-empty buffer is no match.
    pub(super) fn paren_follows(&self) -> bool {
        self.buf.is_empty() && self.lex.peek_raw() == Some(b'(')
    }

    /// A line continuation between the two `(`: some shells join them to `((`,
    /// others read two subshells (DIALECT), so the rest is refused.
    fn refuse_continued_paren(&mut self) -> Parse<()> {
        if !self.buf.is_empty() {
            return Ok(());
        }
        let mut rest = self.lex.text_from(self.lex.pos());
        let mut continued = false;
        while let Some(after) = rest.strip_prefix("\\\n") {
            rest = after;
            continued = true;
        }
        if continued && rest.starts_with('(') {
            return Err(self.refuse_rest(self.last_end.saturating_sub(1)));
        }
        Ok(())
    }

    /// Consumes the second `(` of `((` if it follows.
    fn arithmetic_open(&mut self) -> bool {
        if self.paren_follows() {
            self.lex.bump_raw();
            return true;
        }
        false
    }

    /// The expression up to the `))` after `((`, which is consumed. It is
    /// read by the tokenizer in its own mode, so the buffer must be empty.
    fn arithmetic_expression(&mut self) -> Parse<Word> {
        let first = self.lex.next_token(Mode::Arithmetic);
        let expression = match first.kind {
            TokenKind::Operator(Operator::DoubleRParen) => {
                self.last_end = first.span.end;
                let at = first.span.start;
                return Ok(Word {
                    span: Span::new(at, at),
                    parts: Vec::new(),
                });
            }
            TokenKind::Word(word) => word,
            _ => return Err(self.fail_with(first)),
        };
        let close = self.lex.next_token(Mode::Arithmetic);
        if close.kind != TokenKind::Operator(Operator::DoubleRParen) {
            return Err(self.fail_with(close));
        }
        self.last_end = close.span.end;
        Ok(expression)
    }

    /// Fails at a token that was read outside the parser's own reading.
    fn fail_with(&mut self, token: Token) -> super::Failure {
        self.buf.push_front(super::Tok { token, slot: 0 });
        self.fail()
    }

    fn if_clause(&mut self, start: usize) -> Parse<CompoundKind> {
        let mut branches = Vec::new();
        let mut branch_start = start;
        loop {
            let condition = self.body(&Stop::words(&["then"]))?;
            self.expect_word("then")?;
            let body = self.body(&Stop::words(&["elif", "else", "fi"]))?;
            branches.push(IfBranch {
                span: Span::new(branch_start, body.span.end),
                condition,
                body,
            });
            if self.look(true) != Class::Word(Some("elif")) {
                break;
            }
            branch_start = self.bump().token.span.start;
        }
        let else_body = if self.look(true) == Class::Word(Some("else")) {
            self.bump();
            Some(self.body(&Stop::words(&["fi"]))?)
        } else {
            None
        };
        self.expect_word("fi")?;
        Ok(CompoundKind::If {
            branches,
            else_body,
        })
    }

    fn while_clause(&mut self, until: bool) -> Parse<CompoundKind> {
        let condition = self.body(&Stop::words(&["do"]))?;
        self.expect_word("do")?;
        let body = self.body(&Stop::words(&["done"]))?;
        self.expect_word("done")?;
        Ok(if until {
            CompoundKind::Until { condition, body }
        } else {
            CompoundKind::While { condition, body }
        })
    }

    /// `for` and `select` after the keyword.
    fn for_clause(&mut self, select: bool) -> Parse<CompoundKind> {
        if !select && self.look(true) == Class::Op(Operator::LParen) {
            self.bump();
            // A syntax error for the others.
            self.extension_only(Divergence::DoubleParen)?;
            self.refuse_continued_paren()?;
            if !self.arithmetic_open() {
                return Err(self.fail());
            }
            let header = self.arithmetic_expression()?;
            if has_subscript(&header, self.input)
                || hides_arithmetic_code(&header.parts, self.input)
            {
                return Err(Self::ambiguous(header.span));
            }
            self.finish_loop_head();
            let body = self.loop_body()?;
            return Ok(CompoundKind::ArithFor { header, body });
        }
        if !matches!(self.look(false), Class::Word(Some(text)) if is_name(text)) {
            return Err(self.fail());
        }
        let name = self.bump().token.span;
        self.skip_newlines(true);
        let mut items = None;
        if self.look(true) == Class::Word(Some("in")) {
            self.bump();
            let mut words = Vec::new();
            loop {
                match self.look(false) {
                    Class::Word(_) | Class::Op(Operator::LBrace | Operator::RBrace) => {
                        words.push(self.bump_word());
                    }
                    Class::Op(Operator::Semi) | Class::Newline => break,
                    _ => return Err(self.fail()),
                }
            }
            items = Some(words);
        }
        self.finish_loop_head();
        let body = self.loop_body()?;
        Ok(if select {
            CompoundKind::Select { name, items, body }
        } else {
            CompoundKind::For { name, items, body }
        })
    }

    /// The `;` and newlines between the head of a loop and its `do`.
    fn finish_loop_head(&mut self) {
        if self.look(false) == Class::Op(Operator::Semi) {
            self.bump();
        }
        self.skip_newlines(true);
    }

    /// `do …; done`.
    fn loop_body(&mut self) -> Parse<Program> {
        self.expect_word("do")?;
        let body = self.body(&Stop::words(&["done"]))?;
        self.expect_word("done")?;
        Ok(body)
    }

    /// `case word in [(] pattern [| pattern]… ) commands ;; … esac`.
    fn case_clause(&mut self) -> Parse<CompoundKind> {
        if !matches!(
            self.look(false),
            Class::Word(_) | Class::Op(Operator::LBrace | Operator::RBrace)
        ) {
            return Err(self.fail());
        }
        let subject = self.bump_word();
        self.skip_newlines(true);
        self.expect_word("in")?;
        let mut clauses = Vec::new();
        loop {
            // The patterns are read in their own mode; the token that ended
            // the previous clause is already consumed.
            let class = loop {
                match self.look_in(Mode::CasePattern, true) {
                    Class::Newline => {
                        self.bump();
                    }
                    class => break class,
                }
            };
            match class {
                Class::Word(Some("esac")) => {
                    self.bump();
                    break;
                }
                Class::Eof | Class::Error => return Err(self.fail()),
                _ => {}
            }
            let start = self.next_span().start;
            if class == Class::Op(Operator::LParen) {
                self.bump();
            }
            let mut patterns = Vec::new();
            loop {
                if !matches!(self.look_in(Mode::CasePattern, false), Class::Word(_)) {
                    return Err(self.fail());
                }
                patterns.push(self.bump_word());
                match self.look_in(Mode::CasePattern, false) {
                    Class::Op(Operator::Pipe) => {
                        self.bump();
                    }
                    Class::Op(Operator::RParen) => {
                        self.bump();
                        break;
                    }
                    _ => return Err(self.fail()),
                }
            }
            let lists = self.lists(&Stop::CASE_BODY)?;
            let body = self.program_of(lists);
            let kind = match self.look(true) {
                Class::Op(Operator::DoubleSemi) => Some(CaseTerminatorKind::Break),
                Class::Op(Operator::SemiAmp) => {
                    self.extension_only(Divergence::SemiAmp)?;
                    Some(CaseTerminatorKind::FallThrough)
                }
                Class::Op(Operator::DoubleSemiAmp) => {
                    self.extension_only(Divergence::DoubleSemiAmp)?;
                    Some(CaseTerminatorKind::Continue)
                }
                Class::Word(Some("esac")) => None,
                _ => return Err(self.fail()),
            };
            let terminator = kind.map(|kind| CaseTerminator {
                kind,
                span: self.bump().token.span,
            });
            clauses.push(CaseClause {
                span: Span::new(start, self.last_end),
                patterns,
                body,
                terminator,
            });
        }
        Ok(CompoundKind::Case { subject, clauses })
    }

    /// `[[ … ]]` after the opening: the words up to `]]`. No command runs in
    /// there but through substitutions, which the words hold as trees. A
    /// condition with anything else between its words (operators, newlines, a
    /// word a dialect refuses) is kept unread as a whole, up to its `]]`:
    /// none of it may be read as commands.
    fn test_clause(&mut self) -> Parse<CompoundKind> {
        let start = self.last_end.saturating_sub(2);
        let mut words: Vec<Word> = Vec::new();
        let mut parens = 0usize;
        let mut unread = false;
        loop {
            match self.look(true) {
                // Within parentheses `]]` can be part of a pattern.
                Class::Word(Some("]]")) if parens == 0 => {
                    self.bump();
                    if unread || self.evaluates_subscript(&words) {
                        let span = Span::new(start, self.last_end);
                        return Err(Self::ambiguous(span));
                    }
                    return Ok(CompoundKind::Test(words));
                }
                Class::Word(_) | Class::Op(Operator::LBrace | Operator::RBrace) => {
                    words.push(self.bump_word());
                    continue;
                }
                Class::Eof => return Err(self.fail()),
                Class::Error if !self.next_is_refused_word() => return Err(self.fail()),
                Class::Op(Operator::LParen) => parens += 1,
                Class::Op(Operator::RParen) => parens = parens.saturating_sub(1),
                _ => {}
            }
            unread = true;
            self.bump();
        }
    }

    /// Whether the next token stands for a word a dialect refuses; the cursor
    /// stands behind it.
    fn next_is_refused_word(&self) -> bool {
        matches!(
            self.buf.front().map(|tok| &tok.token.kind),
            Some(TokenKind::Error(LexError::DialectSyntax))
        )
    }

    /// Whether the words hold an operator that evaluates its operands as
    /// arithmetic (`-eq`, …, `-v`) next to a word with a subscript: the shell
    /// evaluates the subscript, which can run a command.
    fn evaluates_subscript(&self, words: &[Word]) -> bool {
        const OPERATORS: &[&str] = &["-eq", "-ne", "-lt", "-gt", "-le", "-ge", "-v"];
        words.iter().any(|w| {
            w.plain_text(self.input)
                .is_some_and(|text| OPERATORS.contains(&text))
        }) && words
            .iter()
            .any(|w| has_subscript(w, self.input) || hides_arithmetic_code(&w.parts, self.input))
    }
}

/// Whether the text of `word` outside its expansions holds a `[`, the start
/// of a subscript that the shell evaluates as arithmetic.
fn has_subscript(word: &Word, input: &str) -> bool {
    outside_expansions(word, input).any(|byte| byte == b'[')
}

/// An arithmetic expression the parser reads as such: digits, operators,
/// blanks and parentheses, with expansions. Anything with a name in it could
/// be a command in the POSIX shells' reading `( (name) )`.
fn is_plain_arithmetic(word: &Word, input: &str) -> bool {
    outside_expansions(word, input).all(|byte| {
        byte.is_ascii_digit()
            || matches!(
                byte,
                b' ' | b'\t'
                    | b'\n'
                    | b'+'
                    | b'-'
                    | b'*'
                    | b'/'
                    | b'%'
                    | b'<'
                    | b'>'
                    | b'='
                    | b'!'
                    | b'&'
                    | b'|'
                    | b'^'
                    | b'~'
                    | b'?'
                    | b':'
                    | b','
                    | b'('
                    | b')'
                    | b'.'
            )
    })
}

/// The bytes of `word` that are not inside an expansion.
fn outside_expansions<'a>(word: &'a Word, input: &'a str) -> impl Iterator<Item = u8> + 'a {
    let text = word.span.slice(input).unwrap_or("");
    let base = word.span.start;
    let mut expansions = word
        .parts
        .iter()
        .filter(|part| {
            matches!(
                part.kind,
                PartKind::Parameter(_)
                    | PartKind::CommandSubstitution(_)
                    | PartKind::Backticks(_)
                    | PartKind::Arithmetic(_)
                    | PartKind::ProcessSubstitution { .. }
                    | PartKind::CommandSubstitutionTree(_)
                    | PartKind::BackticksTree(_)
                    | PartKind::ProcessSubstitutionTree { .. }
                    | PartKind::FunctionSubstitutionTree { .. }
            )
        })
        .peekable();
    text.bytes().enumerate().filter_map(move |(at, byte)| {
        let at = base + at;
        while expansions.next_if(|part| part.span.end <= at).is_some() {}
        let inside = expansions.peek().is_some_and(|part| part.span.start <= at);
        (!inside).then_some(byte)
    })
}
