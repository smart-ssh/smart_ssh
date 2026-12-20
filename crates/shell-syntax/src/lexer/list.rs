//! Command lists: what the cursor needs to know to find the end of a nested
//! `$(…)`, `<(…)` or `` `…` `` and to tokenize the top level: which words start
//! a command, and which `)` ends a `case` pattern instead of the list.
//!
//! When the tokenizer runs alone, nested lists hold no compound commands: they
//! are refused (ADR 0179; the parser reads them, ADR 0181), so the `if`, loop,
//! `case`, group and subshell tracking serves the top level, where
//! only a separator, a pipe operator or a closing reserved word may follow the
//! end of a compound command.
//!
//! This is deliberately not a parser: it keeps a stack of the open compound
//! commands and a stack of `case` statements, and only reads the tokens it is
//! given.

use super::{Lexer, Mode, Position, Res};
use crate::ast::Program;
use crate::parser::NestedEnd;
use crate::span::Span;
use crate::token::{LexError, Operator, Token, TokenKind, Word};

/// What ends a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Closer {
    /// `)`: `$(…)`, `<(…)`, `>(…)`.
    Paren,
    /// The end of the text between two backticks.
    Backticks,
    /// `}` at the start of a command: `${ …; }`, `${| …; }` (parser only).
    Brace,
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

/// Where an `if` statement is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IfPhase {
    /// After `if` or `elif`, before `then`.
    Condition,
    /// After `then`: `elif`, `else` and `fi` may follow.
    Then,
    /// After `else`: only `fi` may follow.
    Else,
}

/// Where a loop is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopPhase {
    /// Before `do`.
    Head,
    /// After `do`, before `done`.
    Body,
}

/// An open compound command that a closing word has to match: `}` a group,
/// `)` a subshell, a reserved word the statement (in the phase it is in).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    If(IfPhase),
    Loop(LoopPhase),
    Case,
    Group,
    Subshell,
}

/// Reserved words after which a command follows.
const COMMAND_PREFIX_WORDS: &[&str] = &[
    "if", "then", "else", "elif", "do", "while", "until", "!", "time",
];

/// Reserved words that continue or close a compound command; the only words
/// that may follow the end of one. Each is accepted only if it closes the
/// innermost open compound command in its current phase
/// ([`State::closes_open_command`]).
const CLOSING_WORDS: &[&str] = &["then", "else", "elif", "fi", "do", "done", "esac"];

/// Words read as reserved words in command position by bash.
pub(super) const RESERVED_WORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "do", "done", "case", "esac", "for", "while", "until",
    "select", "in", "function", "coproc", "time", "{", "}", "[[", "]]", "!",
];

/// Words that open a compound command in zsh or ksh93 (DIALECT): they take
/// their arguments, then a group or a list that no other shell reads as one.
/// The top level refuses them at command start; a nested list refuses them
/// with [`RESERVED_WORDS`].
const OTHER_SHELL_COMPOUND_WORDS: &[&str] = &["namespace", "repeat", "foreach", "end", "always"];

/// Words that start a function definition or a coprocess (DIALECT): zsh reads
/// them as reserved words only when no redirection precedes them, and as
/// arguments after an assignment prefix; the other shells read `coproc` and
/// `function` in ways that differ. The top level refuses them at every command
/// start; a nested list refuses them with [`RESERVED_WORDS`].
const DEFINITION_WORDS: &[&str] = &["function", "coproc"];

/// Precommand modifiers of zsh (DIALECT): zsh reads the word after one as the
/// command word, while bash and the POSIX shells read the modifier as an
/// ordinary command name and the next word as its argument. The list driver
/// follows neither reading, so both the top level and a nested list refuse them
/// at command start, after a leading redirection and after `time`, until the
/// parser reads them (ADR 0181; this list driver serves the tokenizer alone).
const PRECOMMAND_WORDS: &[&str] = &["nocorrect", "noglob", "builtin", "command", "exec", "-"];

struct State {
    command_start: bool,
    /// A compound command (`)`, `}`, `fi`, `done`, `esac`, `]]`, `))`) just
    /// ended: only a separator, a pipe operator or a closing reserved word may
    /// follow (`State::refuses_unreadable_token`), so no `(` and no opening word.
    after_end: bool,
    /// Inside `[[ … ]]`, whose `]]` is the end of a compound command.
    in_test: bool,
    /// A redirection came before the command word: whether a reserved word or
    /// `{` after it is one depends on the shell (DIALECT: zsh reads it; bash,
    /// dash, ksh93, mksh, posh and ash do not), so both the top level
    /// (`State::refuses_unreadable_token`) and a nested list refuse them.
    leading_redirect: bool,
    /// The next word is the target of a redirection, not a command.
    redirect_target: bool,
    /// `time` was read in command position: `-p` and `--` keep the command
    /// position, and no opening word may follow (DIALECT: dash, posh and ash
    /// read `time` as a command and `case` after it as its argument).
    after_time: bool,
    parens: usize,
    /// The open compound commands, innermost last: a closing word, `}`, `)` or
    /// the end of a `case` clause is accepted only for the innermost one.
    open: Vec<Open>,
    cases: Vec<Case>,
}

impl State {
    fn new() -> Self {
        Self {
            command_start: true,
            after_end: false,
            in_test: false,
            leading_redirect: false,
            redirect_target: false,
            after_time: false,
            parens: 0,
            open: Vec::new(),
            cases: Vec::new(),
        }
    }

    /// What the cursor needs to know about the next token's position. A
    /// redirection before the command word, a `case` head and a `case` pattern
    /// list are no command position for a `(`: `>f (a)` is no subshell, and
    /// `case x in (a)` reads differently in zsh.
    fn position(&self) -> Position {
        Position {
            command_start: self.command_start
                && !self.after_end
                && !self.leading_redirect
                && !matches!(self.mode(), Mode::CasePattern),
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

    /// Whether the closing word `word` fits the innermost open compound
    /// command in its current phase: `then` an `if` before its `then`,
    /// `elif`/`else` one after it, `fi` one after `then` or `else`; `do` a loop
    /// before its `do`, `done` one after it; `esac` a `case` in its clauses.
    fn closes_open_command(&self, word: &str) -> bool {
        match (word, self.open.last()) {
            ("then", Some(Open::If(IfPhase::Condition)))
            | ("elif" | "else", Some(Open::If(IfPhase::Then)))
            | ("fi", Some(Open::If(IfPhase::Then | IfPhase::Else)))
            | ("do", Some(Open::Loop(LoopPhase::Head)))
            | ("done", Some(Open::Loop(LoopPhase::Body))) => true,
            ("esac", Some(Open::Case)) => matches!(top_state(&self.cases), Some(CaseState::Body)),
            _ => false,
        }
    }

    /// Whether the innermost open compound command is `kind`.
    fn innermost(&self, kind: Open) -> bool {
        self.open.last() == Some(&kind)
    }

    /// Ends the innermost open compound command if `ends` accepts it; does
    /// nothing otherwise (the top level refuses a closer that does not match
    /// before it is observed).
    fn close(&mut self, ends: impl Fn(&Open) -> bool) {
        if self.open.last().is_some_and(ends) {
            self.open.pop();
        }
    }

    /// Moves the innermost open `if` or loop to the phase `word` starts.
    fn advance(&mut self, word: &str) {
        match (word, self.open.last_mut()) {
            ("then", Some(Open::If(phase))) => *phase = IfPhase::Then,
            ("elif", Some(Open::If(phase))) => *phase = IfPhase::Condition,
            ("else", Some(Open::If(phase))) => *phase = IfPhase::Else,
            ("do", Some(Open::Loop(phase))) => *phase = LoopPhase::Body,
            _ => {}
        }
    }

    /// Whether the top level refuses `token` here instead of tokenizing on
    /// (the caller ends the token stream with `AmbiguousConstruct`, ADR 0179).
    /// Three steps, each only for what the shells read differently or report
    /// as a syntax error:
    ///
    /// 1. In a `case` head or pattern list and for every operator: refuse an
    ///    operator that fits no position (`case x | in`, `case x ; in`, a `)`
    ///    or `}` that closes nothing, a `(` or `{` after the end of a compound
    ///    command).
    /// 2. After `time` and at a command start after a leading redirection:
    ///    refuse every reserved word, other-shell word, precommand word and
    ///    `{`, and after `time` also `(`
    ///    (DIALECT: zsh reads a reserved word or `{` after a redirection, bash,
    ///    dash, ksh93, mksh, posh and ash do not; dash, posh and ash read
    ///    `time` as a command).
    /// 3. At a command start and after the end of a compound command: refuse
    ///    a closing word (`then`, `fi`, `done`, …) that does not continue the
    ///    innermost open compound command in its phase, and at a command start
    ///    a word that opens a compound command in zsh or ksh93 and a zsh
    ///    precommand modifier (zsh reads the word after it as the command
    ///    word, which this driver does not follow). After the end
    ///    only, refuse every other word and token too: only a newline, a
    ///    comment, a separator or the closer of the innermost command may
    ///    follow it.
    ///
    /// Before all three: a command word (at a command start, after the end of
    /// a compound command, after `time`) that contains a line continuation is
    /// refused, whatever it spells, because the shells read the joined text;
    /// so is an assignment word at a command start or after `time` (DIALECT:
    /// zsh reads a precommand modifier after an assignment prefix as a command
    /// word, the other shells as an argument), until the parser reads
    /// assignment prefixes (ADR 0181).
    fn refuses_unreadable_token(&self, token: &Token, input: &str) -> bool {
        match &token.kind {
            TokenKind::Newline | TokenKind::Comment => false,
            TokenKind::Operator(op) => self.refuses_operator(*op),
            // Case patterns are no commands: the case state tracks them.
            TokenKind::Word(_) if !matches!(self.mode(), Mode::Normal) => false,
            TokenKind::Word(word) => {
                if self.redirect_target {
                    return false;
                }
                // A continuation inside a command word hides what the shell
                // joins it to (`repe\<newline>at`, `no\<newline>glob`).
                if (self.command_start || self.after_end || self.after_time)
                    && has_line_continuation(word)
                {
                    return true;
                }
                if (self.command_start || self.after_time) && is_assignment_word(word, input) {
                    return true;
                }
                let Some(text) = reserved_text(word, input) else {
                    return self.after_end;
                };
                if self.after_time || (self.command_start && self.leading_redirect) {
                    return RESERVED_WORDS.contains(&text)
                        || OTHER_SHELL_COMPOUND_WORDS.contains(&text)
                        || PRECOMMAND_WORDS.contains(&text);
                }
                if CLOSING_WORDS.contains(&text) {
                    return (self.command_start || self.after_end)
                        && !self.closes_open_command(text);
                }
                self.after_end
                    || (self.command_start
                        && (OTHER_SHELL_COMPOUND_WORDS.contains(&text)
                            || PRECOMMAND_WORDS.contains(&text)
                            || DEFINITION_WORDS.contains(&text)))
            }
            _ => self.after_end,
        }
    }

    /// The operator part of [`State::refuses_unreadable_token`]: step 1, and
    /// the `{` of steps 2 and 3 and the `(` after `time` (step 2) or after the
    /// end of a compound command (step 3).
    fn refuses_operator(&self, op: Operator) -> bool {
        match (self.mode(), op) {
            // `case x | in` and `case x) in` have no pattern (list) yet.
            (Mode::CasePattern, Operator::Pipe | Operator::RParen) => {
                !matches!(top_state(&self.cases), Some(CaseState::Pattern { .. }))
            }
            (Mode::CasePattern, _) => true,
            (_, Operator::RParen) => !self.innermost(Open::Subshell),
            (_, Operator::RBrace) => {
                (self.command_start || self.after_end) && !self.innermost(Open::Group)
            }
            (_, Operator::DoubleSemi | Operator::SemiAmp | Operator::DoubleSemiAmp) => {
                !(self.innermost(Open::Case)
                    && matches!(top_state(&self.cases), Some(CaseState::Body)))
            }
            (_, Operator::LParen) => self.after_end || self.after_time,
            (_, Operator::LBrace) => {
                self.after_end || self.after_time || (self.command_start && self.leading_redirect)
            }
            _ => false,
        }
    }

    fn observe(&mut self, token: &Token, input: &str) {
        let after_end = std::mem::take(&mut self.after_end);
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
                self.after_time = false;
            }
            TokenKind::Redirect(_) => {
                self.leading_redirect |= self.command_start;
                self.redirect_target = true;
            }
            TokenKind::Word(word) => {
                if std::mem::take(&mut self.redirect_target) {
                    return;
                }
                // `[[` and `]]` are glob text to `plain_text`, but their raw
                // text is exact: a quoted or escaped one differs from it.
                self.word(reserved_text(word, input), after_end);
            }
            TokenKind::Operator(op) => self.operator(*op, after_end),
            _ => {}
        }
    }

    fn word(&mut self, text: Option<&str>, after_end: bool) {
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
                    self.close(|open| *open == Open::Case);
                    self.command_start = false;
                    self.after_end = true;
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
        if self.in_test && text == Some("]]") {
            self.in_test = false;
            self.command_start = false;
            self.after_end = true;
            return;
        }
        // After the end of a compound command only a closing word can follow
        // (`State::refuses_unreadable_token`); it is reserved wherever command position was
        // lost (`(a) fi`), and refused unless it closes the innermost open
        // compound command.
        let reserved = match text {
            Some(word) if after_end && CLOSING_WORDS.contains(&word) => text,
            _ if self.command_start => text,
            _ => None,
        };
        match reserved {
            Some("case") => {
                self.cases.push(Case {
                    state: CaseState::Head { subject: false },
                    parens_base: self.parens,
                });
                self.open.push(Open::Case);
                self.command_start = false;
            }
            Some("esac") if matches!(top_state(&self.cases), Some(CaseState::Body)) => {
                self.cases.pop();
                self.close(|open| *open == Open::Case);
                self.command_start = false;
                self.after_end = true;
            }
            Some("fi") => {
                self.close(|open| matches!(open, Open::If(_)));
                self.command_start = false;
                self.leading_redirect = false;
                self.after_end = true;
            }
            Some("done") => {
                self.close(|open| matches!(open, Open::Loop(_)));
                self.command_start = false;
                self.leading_redirect = false;
                self.after_end = true;
            }
            Some("[[") => {
                self.in_test = true;
                self.command_start = false;
                self.leading_redirect = false;
            }
            Some("for" | "select") => {
                self.open.push(Open::Loop(LoopPhase::Head));
                self.command_start = false;
                self.leading_redirect = false;
            }
            Some(word) if COMMAND_PREFIX_WORDS.contains(&word) => {
                match word {
                    "if" => self.open.push(Open::If(IfPhase::Condition)),
                    "while" | "until" => self.open.push(Open::Loop(LoopPhase::Head)),
                    _ => self.advance(word),
                }
                self.after_time = word == "time";
            }
            _ => {
                self.command_start = false;
                self.leading_redirect = false;
            }
        }
    }

    fn operator(&mut self, op: Operator, after_end: bool) {
        self.redirect_target = false;
        self.leading_redirect = false;
        self.after_time = false;
        if let Some(case) = self.cases.last_mut() {
            match (case.state, op) {
                (CaseState::Head { .. }, _) => return,
                (CaseState::Pattern { .. }, Operator::Pipe) => {
                    case.state = CaseState::Pattern { start: false };
                    return;
                }
                (CaseState::Pattern { .. }, Operator::RParen) => {
                    case.state = CaseState::Body;
                    self.command_start = true;
                    return;
                }
                // Defensive: the cursor refuses a `(` in a pattern list, so
                // nothing else but `|` and `)` arrives here.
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
                self.open.push(Open::Subshell);
                self.command_start = true;
            }
            Operator::RParen => {
                self.parens = self.parens.saturating_sub(1);
                self.close(|open| *open == Open::Subshell);
                self.command_start = true;
                self.after_end = true;
            }
            Operator::LBrace if self.command_start => {
                self.open.push(Open::Group);
            }
            Operator::RBrace => {
                if self.command_start || after_end {
                    self.close(|open| *open == Open::Group);
                }
                self.command_start = false;
                self.after_end = true;
            }
            Operator::DoubleRParen => {
                self.command_start = false;
                self.after_end = true;
            }
            Operator::LBrace => self.command_start = false,
            _ => self.command_start = true,
        }
    }
}

/// Whether a word starts like an assignment: a non-empty text, then `=`, `+=`
/// or a subscript (`a=1`, `a+=1`, `a[1]=1`), with no quote, escape, `$` or
/// backtick in it. The shells differ on what a name is (zsh accepts a leading
/// digit, ksh93 non-ASCII letters), so every such word counts, whether or not
/// bash reads it as an assignment (DIALECT).
fn is_assignment_word(word: &Word, input: &str) -> bool {
    let Some(text) = word.span.slice(input) else {
        return false;
    };
    let Some(end) = text.find(['=', '[']) else {
        return false;
    };
    let mut name = &text[..end];
    if text[end..].starts_with('=') {
        name = name.strip_suffix('+').unwrap_or(name);
    }
    !name.is_empty() && !name.contains(['\'', '"', '\\', '$', '`'])
}

/// Whether the word contains a line continuation.
fn has_line_continuation(word: &Word) -> bool {
    word.parts
        .iter()
        .any(|part| matches!(part.kind, crate::token::PartKind::LineContinuation))
}

/// The text of a word that can be a reserved word: unquoted literal text, or
/// exactly `[[` or `]]` (glob text to `plain_text`, but a quoted or escaped one
/// differs from its raw text).
fn reserved_text<'a>(word: &Word, input: &'a str) -> Option<&'a str> {
    word.plain_text(input)
        .or_else(|| word.span.slice(input).filter(|t| matches!(*t, "[[" | "]]")))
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
            self.position = state.position();
            let token = self.next_token(state.mode());
            match token.kind {
                TokenKind::Eof => return tokens,
                TokenKind::Error(_) => {
                    tokens.push(token);
                    return tokens;
                }
                _ => {}
            }
            if state.refuses_unreadable_token(&token, self.input) {
                // Refused: what follows the end of a compound command, which
                // the shells read differently, and unmatched closers,
                // `case`-head operators and leading-redirection forms that are
                // out of place or read differently (ADR 0179); the parser
                // reads these (ADR 0181).
                tokens.push(Token {
                    kind: TokenKind::Error(LexError::AmbiguousConstruct),
                    span: Span::new(token.span.start, self.input.len()),
                });
                return tokens;
            }
            state.observe(&token, self.input);
            tokens.push(token);
        }
    }

    /// Reads a nested list with `read`, which starts at the cursor: the
    /// here-documents of the line before it are not its own.
    fn in_nested_list<T>(
        &mut self,
        closer: Closer,
        read: impl FnOnce(&mut Self) -> Res<T>,
    ) -> Res<T> {
        let start = self.pos;
        let saved_pending = std::mem::take(&mut self.pending);
        let saved_outer = self.outer_heredocs;
        // DIALECT (#1988): the shells disagree whether the body of a
        // here-document that waits on the line starts after a newline inside
        // the substitution; the parser leaves that text unread.
        self.outer_heredocs |= self.parse.is_some() && !saved_pending.is_empty();
        let saved_due = std::mem::replace(&mut self.heredoc_due, false);
        let saved_expect = self.expect_delimiter.take();
        let saved_closer = self.closer.replace(closer);
        let saved_position = self.position;
        let saved_quotes = std::mem::replace(&mut self.in_double_quotes, false);
        // Set by `outside_quotes` for a `${ …; }` that began inside `"…"`.
        let saved_brace = self.brace_in_quotes;
        self.brace_in_quotes = closer == Closer::Brace && saved_brace;
        let result = read(self);
        self.brace_in_quotes = saved_brace;
        self.closer = saved_closer;
        self.position = saved_position;
        self.in_double_quotes = saved_quotes;
        let newline_inside = self.outer_heredocs
            && self
                .input
                .get(start..self.pos)
                .is_some_and(|text| text.contains('\n'));
        self.outer_heredocs = saved_outer;
        let leftover = !self.pending.is_empty();
        self.pending = saved_pending;
        self.heredoc_due = saved_due;
        self.expect_delimiter = saved_expect;
        match result {
            // A here-document body that starts after the end of the list is
            // not read here.
            Ok(_) if leftover => Err(LexError::UnterminatedHereDoc),
            Ok(_) if newline_inside => Err(LexError::AmbiguousConstruct),
            other => other,
        }
    }

    /// The tokens of a nested list up to its end, which is consumed.
    pub(super) fn list(&mut self, closer: Closer) -> Res<Vec<Token>> {
        self.in_nested_list(closer, |lexer| lexer.read_list(closer))
    }

    /// The commands of a nested list up to its end, which is consumed, as a
    /// tree (parser mode).
    pub(super) fn list_tree(&mut self, closer: Closer) -> Res<Program> {
        self.in_nested_list(closer, |lexer| lexer.nested_tree(closer))
    }

    /// Hands the cursor to the parser for one nested list, within the
    /// nesting budget.
    pub(super) fn nested_tree(&mut self, closer: Closer) -> Res<Program> {
        if !self.enter_nesting() {
            return Err(LexError::NestingTooDeep);
        }
        let result = crate::parser::nested_program(
            self,
            match closer {
                Closer::Paren => NestedEnd::Paren,
                Closer::Brace => NestedEnd::Brace,
                Closer::Backticks => NestedEnd::Text,
            },
        );
        self.leave_nesting();
        result
    }

    fn read_list(&mut self, closer: Closer) -> Res<Vec<Token>> {
        let unterminated = match closer {
            Closer::Paren | Closer::Brace => LexError::UnterminatedSubstitution,
            Closer::Backticks => LexError::UnterminatedBackticks,
        };
        let mut state = State::new();
        let mut tokens = Vec::new();
        loop {
            self.position = state.position();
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
            self.refuse_unreadable_command(&state, &token)?;
            state.observe(&token, self.input);
            tokens.push(token);
        }
    }

    /// Compound commands inside a nested list. The list driver does not track
    /// command position through their ends (a following `then`/`do` or a
    /// command would be read wrongly, and a `)` could end the substitution too
    /// early), so every form is refused until the parser reads nested lists:
    /// a `{` or `}` operator anywhere (the shells read it as a word, a group
    /// or a keyword), a `(` at command start (`((` included), any word there
    /// that a supported shell reads as reserved or as a precommand modifier
    /// ([`RESERVED_WORDS`], [`OTHER_SHELL_COMPOUND_WORDS`], [`PRECOMMAND_WORDS`]) except the prefixes `!` and
    /// `time`, and any such word after a leading redirection, which the shells
    /// read differently. Continuations between the parts of these forms do
    /// not hide them. The top level has its own refusals
    /// ([`State::refuses_unreadable_token`]).
    fn refuse_unreadable_command(&self, state: &State, token: &Token) -> Res<()> {
        if matches!(
            token.kind,
            TokenKind::Operator(Operator::LBrace | Operator::RBrace)
        ) {
            return Err(LexError::AmbiguousConstruct);
        }
        if !state.command_start {
            return Ok(());
        }
        let ambiguous = match &token.kind {
            TokenKind::Operator(Operator::LParen) => true,
            TokenKind::Word(word) => {
                let text = self.text_without_continuations(word);
                (RESERVED_WORDS.contains(&text.as_str())
                    || OTHER_SHELL_COMPOUND_WORDS.contains(&text.as_str())
                    || PRECOMMAND_WORDS.contains(&text.as_str()))
                    && (state.leading_redirect || !matches!(text.as_str(), "!" | "time"))
            }
            _ => false,
        };
        if ambiguous {
            return Err(LexError::AmbiguousConstruct);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guards `State::close` against searching and truncating the stack (the
    /// search is quadratic on `{ { … done done …`; work counts bytes, not
    /// steps, so the linearity test cannot see it).
    #[test]
    fn close_touches_only_the_innermost_compound_command() {
        let mut state = State::new();
        state.open = vec![Open::Group, Open::Loop(LoopPhase::Body)];
        state.close(|open| *open == Open::Group);
        assert_eq!(state.open.len(), 2);
        state.close(|open| matches!(open, Open::Loop(_)));
        assert_eq!(state.open, vec![Open::Group]);
    }
}
