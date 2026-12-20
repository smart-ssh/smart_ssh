//! Compound commands: groups, subshells, `if`, loops, `case`, `[[ … ]]` and
//! arithmetic.

use super::command::is_name;
use super::list::Stop;
use super::{Class, Parse, Parser};
use crate::ast::{
    CaseClause, CaseTerminator, CaseTerminatorKind, Compound, CompoundKind, IfBranch, Program,
};
use crate::lexer::Mode;
use crate::span::Span;
use crate::token::{Operator, RedirectOp, Token, TokenKind, Word};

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
                self.opened(|this| this.for_clause(word == "select"))
            }
            Class::Word(Some("case")) => self.opened(Self::case_clause),
            Class::Word(Some("[[")) => self.opened(Self::test_clause),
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
        if self.buf.is_empty() && self.lex.peek_raw() == Some(b'(') {
            self.lex.bump_raw();
            return Ok(CompoundKind::Arithmetic(self.arithmetic_expression()?));
        }
        let open = self.lex.subshells();
        self.lex.set_subshells(open + 1);
        let body = self.body(&Stop::RPAREN);
        self.lex.set_subshells(open);
        let body = body?;
        self.expect_op(Operator::RParen)?;
        Ok(CompoundKind::Subshell(body))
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
            if self.lex.peek_raw() != Some(b'(') {
                return Err(self.fail());
            }
            self.lex.bump_raw();
            let header = self.arithmetic_expression()?;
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
                Class::Op(Operator::SemiAmp) => Some(CaseTerminatorKind::FallThrough),
                Class::Op(Operator::DoubleSemiAmp) => Some(CaseTerminatorKind::Continue),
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

    /// `[[ … ]]` after the opening: the words up to `]]`. Operators between
    /// them are words of their own; no command runs in there but through
    /// substitutions, which the words hold as trees.
    fn test_clause(&mut self) -> Parse<CompoundKind> {
        let mut words: Vec<Word> = Vec::new();
        let mut newline_allowed = false;
        loop {
            let class = self.look(true);
            let allow = std::mem::take(&mut newline_allowed);
            match class {
                Class::Word(Some("]]")) => {
                    self.bump();
                    return Ok(CompoundKind::Test(words));
                }
                Class::Word(_)
                | Class::Op(Operator::RParen | Operator::LBrace | Operator::RBrace) => {
                    words.push(self.bump_word());
                }
                Class::Op(Operator::AndIf | Operator::OrIf) => {
                    words.push(self.bump_word());
                    newline_allowed = true;
                }
                // A `(` glued to the word before it is an extended glob.
                Class::Op(Operator::LParen)
                    if words
                        .last()
                        .is_some_and(|w| w.span.end == self.next_span().start) =>
                {
                    return Err(self.fail());
                }
                Class::Op(Operator::LParen) => {
                    words.push(self.bump_word());
                    newline_allowed = true;
                }
                // `<` and `>` compare strings here.
                Class::Redirect if self.is_comparison() => words.push(self.bump_word()),
                Class::Newline if allow => {
                    self.bump();
                    newline_allowed = true;
                }
                _ => return Err(self.fail()),
            }
        }
    }

    /// Whether the next token is a `<` or `>` without descriptor.
    fn is_comparison(&self) -> bool {
        matches!(
            self.buf.front().map(|t| &t.token.kind),
            Some(TokenKind::Redirect(r)) if r.fd.is_none()
                && matches!(r.op, RedirectOp::In | RedirectOp::Out)
        )
    }
}
