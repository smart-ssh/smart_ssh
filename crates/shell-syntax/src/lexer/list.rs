//! Command lists: what the cursor needs to know to find the end of a nested
//! `$(…)`, `<(…)`, `` `…` `` or `${ …; }` (and what [`Lexer::tokenize`] needs
//! for the top level): which `)` ends a `case` pattern instead of the list,
//! which `}` closes a group, which words start a command.
//!
//! This is deliberately not a parser: it keeps a few counters and a stack of
//! `case` statements, and only reads the tokens it is given.

use super::{Lexer, Mode, Res};
use crate::token::{LexError, Operator, Token, TokenKind};

/// What ends a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Closer {
    /// `)`: `$(…)`, `<(…)`, `>(…)`.
    Paren,
    /// `}` in command position: `${ …; }`, `${| …; }`.
    Brace,
    /// The end of the text between two backticks.
    Backticks,
}

/// Where a `case` statement is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaseState {
    /// `case WORD`, before `in`.
    Head { subject: bool },
    /// In a pattern list; `start` before its first pattern, the only place
    /// where `esac` ends the statement.
    Pattern { start: bool },
    /// In the commands of a clause.
    Body,
}

#[derive(Debug, Clone, Copy)]
struct Case {
    state: CaseState,
    /// Open `(` of the enclosing list when the statement began.
    parens_base: usize,
}

/// Reserved words after which a command follows.
const COMMAND_PREFIX_WORDS: &[&str] = &[
    "if", "then", "else", "elif", "do", "while", "until", "!", "time",
];

/// Words the shell reads as reserved words in command position.
pub(super) const RESERVED_WORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "do", "done", "case", "esac", "for", "while", "until",
    "select", "in", "function", "coproc", "time", "{", "}", "[[", "]]", "!",
];

struct State {
    command_start: bool,
    /// A redirection came before the command word: whether a reserved word
    /// after it is one depends on the shell (DIALECT: bash 5 reads it, bash
    /// 3.2, dash, mksh, posh and ash do not).
    leading_redirect: bool,
    /// The next word is the target of a redirection, not a command.
    redirect_target: bool,
    /// `time` was read in command position: `-p` and `--` keep the command
    /// position.
    after_time: bool,
    parens: usize,
    braces: usize,
    cases: Vec<Case>,
}

impl State {
    fn new() -> Self {
        Self {
            command_start: true,
            leading_redirect: false,
            redirect_target: false,
            after_time: false,
            parens: 0,
            braces: 0,
            cases: Vec::new(),
        }
    }

    fn mode(&self) -> Mode<'static> {
        match self.cases.last() {
            Some(Case {
                state: CaseState::Head { .. } | CaseState::Pattern { .. },
                ..
            }) => Mode::CasePattern,
            _ => Mode::Normal,
        }
    }

    /// Whether a `)` now ends a list rather than a pattern or a subshell.
    fn paren_closes_list(&self) -> bool {
        match self.cases.last() {
            Some(case) => matches!(case.state, CaseState::Body) && self.parens <= case.parens_base,
            None => self.parens == 0,
        }
    }

    fn observe(&mut self, token: &Token, input: &str) {
        let top = self.cases.last().map(|case| case.state);
        let in_patterns = matches!(
            top,
            Some(CaseState::Head { .. } | CaseState::Pattern { .. })
        );
        match &token.kind {
            TokenKind::Newline if in_patterns => {}
            TokenKind::Newline => {
                self.command_start = true;
                self.leading_redirect = false;
            }
            TokenKind::Redirect(_) => {
                self.leading_redirect |= self.command_start;
                self.redirect_target = true;
            }
            TokenKind::Word(word) => {
                if std::mem::take(&mut self.redirect_target) {
                    return;
                }
                let text = word.plain_text(input);
                self.word(text);
            }
            TokenKind::Operator(op) => self.operator(*op),
            _ => {}
        }
    }

    fn word(&mut self, text: Option<&str>) {
        let was_after_time = std::mem::take(&mut self.after_time);
        if let Some(case) = self.cases.last_mut() {
            match case.state {
                CaseState::Head { subject: false } => {
                    case.state = CaseState::Head { subject: true };
                    return;
                }
                CaseState::Head { subject: true } => {
                    if text == Some("in") {
                        case.state = CaseState::Pattern { start: true };
                    }
                    return;
                }
                CaseState::Pattern { start: true } if text == Some("esac") => {
                    self.cases.pop();
                    self.command_start = false;
                    return;
                }
                CaseState::Pattern { .. } => {
                    case.state = CaseState::Pattern { start: false };
                    return;
                }
                CaseState::Body => {}
            }
        }
        if was_after_time && matches!(text, Some("-p" | "--")) {
            self.after_time = true;
            return;
        }
        let reserved = if self.command_start { text } else { None };
        match reserved {
            Some("case") => {
                self.cases.push(Case {
                    state: CaseState::Head { subject: false },
                    parens_base: self.parens,
                });
                self.command_start = false;
            }
            Some("esac") if matches!(top_state(&self.cases), Some(CaseState::Body)) => {
                self.cases.pop();
                self.command_start = false;
            }
            Some(word) if COMMAND_PREFIX_WORDS.contains(&word) => {
                self.after_time = word == "time";
            }
            _ => {
                self.command_start = false;
                self.leading_redirect = false;
            }
        }
    }

    fn operator(&mut self, op: Operator) {
        self.redirect_target = false;
        self.leading_redirect = false;
        if let Some(case) = self.cases.last_mut() {
            match (case.state, op) {
                (CaseState::Head { .. }, _) => return,
                (CaseState::Pattern { .. }, Operator::LParen | Operator::Pipe) => {
                    case.state = CaseState::Pattern { start: false };
                    return;
                }
                (CaseState::Pattern { .. }, Operator::RParen) => {
                    case.state = CaseState::Body;
                    self.command_start = true;
                    return;
                }
                (CaseState::Pattern { .. }, _) => return,
                (
                    CaseState::Body,
                    Operator::DoubleSemi | Operator::SemiAmp | Operator::DoubleSemiAmp,
                ) if self.parens <= case.parens_base => {
                    case.state = CaseState::Pattern { start: true };
                    return;
                }
                (CaseState::Body, _) => {}
            }
        }
        match op {
            Operator::LParen => {
                self.parens += 1;
                self.command_start = true;
            }
            Operator::RParen => {
                self.parens = self.parens.saturating_sub(1);
                self.command_start = true;
            }
            Operator::LBrace if self.command_start => {
                self.braces += 1;
            }
            Operator::RBrace if self.command_start && self.braces > 0 => {
                self.braces -= 1;
                self.command_start = false;
            }
            Operator::LBrace | Operator::RBrace | Operator::DoubleRParen => {
                self.command_start = false;
            }
            _ => self.command_start = true,
        }
    }
}

fn top_state(cases: &[Case]) -> Option<CaseState> {
    cases.last().map(|case| case.state)
}

impl Lexer<'_> {
    /// The top-level list: all tokens up to the end of the input.
    pub(super) fn top_level(&mut self) -> Vec<Token> {
        let mut state = State::new();
        let mut tokens = Vec::new();
        loop {
            let token = self.next_token(state.mode());
            match token.kind {
                TokenKind::Eof => return tokens,
                TokenKind::Error(_) => {
                    tokens.push(token);
                    return tokens;
                }
                _ => {}
            }
            state.observe(&token, self.input);
            tokens.push(token);
        }
    }

    /// The tokens of a nested list up to its end, which is consumed.
    pub(super) fn list(&mut self, closer: Closer) -> Res<Vec<Token>> {
        let saved_pending = std::mem::take(&mut self.pending);
        let saved_due = std::mem::replace(&mut self.heredoc_due, false);
        let saved_expect = self.expect_delimiter.take();
        let saved_closer = self.closer.replace(closer);
        let result = self.read_list(closer);
        self.closer = saved_closer;
        let leftover = !self.pending.is_empty();
        self.pending = saved_pending;
        self.heredoc_due = saved_due;
        self.expect_delimiter = saved_expect;
        match result {
            // A here-document body that starts after the end of the list is
            // not read here.
            Ok(_) if leftover => Err(LexError::UnterminatedHereDoc),
            other => other,
        }
    }

    fn read_list(&mut self, closer: Closer) -> Res<Vec<Token>> {
        let unterminated = match closer {
            Closer::Paren => LexError::UnterminatedSubstitution,
            Closer::Brace => LexError::UnterminatedFunctionSubstitution,
            Closer::Backticks => LexError::UnterminatedBackticks,
        };
        let mut state = State::new();
        let mut tokens = Vec::new();
        loop {
            if closer == Closer::Brace
                && state.command_start
                && !self.heredoc_due
                && state.braces == 0
                && state.cases.is_empty()
            {
                let continued = self.skip_blanks_and_continuations();
                // No delimiter needed after the `}` of `${ …; }`: `${ a; }x`.
                if self.peek() == Some(b'}') {
                    // Whether the shells read a `}` after a continuation as
                    // the closer differs: refuse it.
                    if continued {
                        return Err(LexError::LineContinuation);
                    }
                    self.bump();
                    return Ok(tokens);
                }
            }
            let token = self.next_token(state.mode());
            match &token.kind {
                TokenKind::Eof if matches!(closer, Closer::Backticks) => {
                    return Ok(tokens);
                }
                TokenKind::Eof => return Err(unterminated),
                TokenKind::Error(reason) => return Err(*reason),
                TokenKind::Operator(Operator::RParen)
                    if closer == Closer::Paren && state.paren_closes_list() =>
                {
                    return Ok(tokens);
                }
                _ => {}
            }
            self.refuse_unreadable_command(&state, &token, tokens.last())?;
            state.observe(&token, self.input);
            tokens.push(token);
        }
    }

    /// Commands inside a nested list whose end the list driver cannot find:
    /// it does not read `((…))` (arithmetic text with unbalanced quotes or
    /// parentheses), `[[ … ]]` (operands that look like operators), or the
    /// forms `function NAME` and `coproc NAME`, after which a compound command
    /// follows without a command word; and reserved words after a leading
    /// redirection, which the shells read differently. Continuations between
    /// the parts of these forms do not hide them. The top level is read by the
    /// parser, which switches modes; inside `$(…)` there is no such driver yet.
    fn refuse_unreadable_command(
        &self,
        state: &State,
        token: &Token,
        before: Option<&Token>,
    ) -> Res<()> {
        if !state.command_start {
            return Ok(());
        }
        let ambiguous = match &token.kind {
            // Two `(` with nothing but continuations between them are `((`.
            TokenKind::Operator(Operator::LParen) => before.is_some_and(|b| {
                matches!(b.kind, TokenKind::Operator(Operator::LParen))
                    && self.only_continuations(b.span.end, token.span.start)
            }),
            TokenKind::Word(word) => {
                let text = self.text_without_continuations(word);
                matches!(text.as_str(), "[[" | "function" | "coproc")
                    || (state.leading_redirect && RESERVED_WORDS.contains(&text.as_str()))
            }
            TokenKind::Operator(Operator::LBrace | Operator::RBrace) => state.leading_redirect,
            _ => false,
        };
        if ambiguous {
            return Err(LexError::AmbiguousConstruct);
        }
        Ok(())
    }

    /// Skips blanks and `\<newline>` pairs; whether a continuation was skipped.
    fn skip_blanks_and_continuations(&mut self) -> bool {
        let mut continued = false;
        loop {
            self.skip_blanks();
            if self.peek() == Some(b'\\') && self.peek_at(1) == Some(b'\n') {
                self.bump_n(2);
                continued = true;
            } else {
                return continued;
            }
        }
    }

    /// Whether `from..to` holds nothing but `\<newline>` pairs.
    fn only_continuations(&self, from: usize, to: usize) -> bool {
        self.input
            .get(from..to)
            .is_some_and(|text| text.replace("\\\n", "").is_empty())
    }
}
