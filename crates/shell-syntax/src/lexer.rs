//! The tokenizer: one cursor over the command text that reads it once, left to
//! right, and yields tokens with exact byte spans.
//!
//! The parser drives the cursor with a [`Mode`], because shell tokenization
//! depends on the grammar position (`case` patterns, arithmetic, here-doc
//! bodies, parameter expansions). The cursor reads forward; it moves backwards
//! only
//!
//! - for [`Lexer::unread`] (re-read the last token under another mode),
//! - to read the inside of `` `…` `` and of an unquoted here-document body a
//!   second time after their end was found (the shell delimits them first),
//! - for the parser, to read a list element once per dialect group (nested
//!   lists are taken from a memo where their dialects allow it),
//!
//! so the total work stays below a small multiple of the input length. A `$((`
//! that does not end in `))` is refused, never read as `$(` + subshell.
//!
//! A here-document body that cannot be delimited without knowing the shell
//! (a line that starts with the delimiter but is not exactly it, or that holds
//! a closer: `)`, `}` or a backtick) is refused inside nested lists; at the
//! top level only a `)` counts, and only once a `(` was read (a subshell). A
//! continued line that contains the delimiter is refused everywhere.
//!
//! Where the shell would read another command than the tokenizer (a line
//! continuation inside an operator, constructs the list driver cannot follow)
//! the tokenizer reports an `Error` token instead. ADR 0179 lists the refusal
//! classes of the tokenizer alone. The parser lifts those for `f()`,
//! `name=(…)` and `case (a)` and the compound commands in nested lists
//! (ADR 0184); function substitutions `${ …; }` and `$[…]` are read as
//! trees, too. A `(` glued to word text or outside a command position (except
//! a plain extended glob group, which only the parser mode reads), and a `#` glued to a
//! redirection operator stay refused. `&>` is refused by the tokenizer alone;
//! for the parser it and the other points of [`crate::dialect`] are read per
//! dialect.
//!
//! Nested substitutions are tokenized in the same pass: a word part holds the
//! tokens inside `$(…)`, `<(…)` and `` `…` `` (a `Program` in parser mode); a
//! small list driver ([`list`]) tracks command position; when the tokenizer
//! runs alone, compound commands in nested lists are refused (ADR 0179).
//! The parser reads them (ADR 0184).
//!
//! Where the shell dialects diverge and the text is kept unread the code says
//! `DIALECT`; the points read per dialect are listed in `dialect.rs`.

mod chars;
mod dialects;
mod expansion;
mod heredoc;
mod list;
mod unread_end;
mod word;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_descriptor;
#[cfg(test)]
mod tests_properties;

pub(crate) use chars::{has_foreign_name_byte, is_name_byte};

use std::collections::HashMap;

use crate::ast::walk::Restricted;
use crate::dialect::{DialectSet, Divergence, Reading};
use crate::parser::BodyMemo;
use crate::span::Span;
use crate::token::{
    Flag, LexError, Operator, Redirect, RedirectFd, RedirectOp, Token, TokenKind, Word,
};

use dialects::Memo;
pub(crate) use dialects::{Checkpoint, Resume, Surroundings};

type Res<T> = Result<T, LexError>;

/// Nesting limit for substitutions, quotes and expansions. The tokenizer recurses
/// for them; beyond this it reports [`LexError::NestingTooDeep`].
const MAX_DEPTH: u32 = 64;
/// Here-document bodies read inside the expansions of another body; each level
/// reads its body twice.
const MAX_HEREDOC_DEPTH: u32 = 2;

/// The grammar position the parser reads the next token in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode<'m> {
    /// Commands, words, operators, redirections.
    Normal,
    /// The pattern list of a `case` clause: `(`, `|` and `)` are separators of
    /// patterns, `{` and `}` are ordinary pattern text.
    CasePattern,
    /// The expression of `((…))`: one word up to the `))` at depth zero, then
    /// [`Operator::DoubleRParen`].
    Arithmetic,
    /// The body of a here-document with this delimiter.
    HereDocBody {
        delimiter: &'m str,
        strip_tabs: bool,
        quoted: bool,
    },
    /// The inside of `${…}` when the parser meets the opening itself: one word
    /// up to the unmatched `}`, then [`Operator::RBrace`].
    Parameter,
}

/// The result of [`Lexer::tokenize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tokenized {
    /// All tokens of the top-level list, without the final [`TokenKind::Eof`].
    pub tokens: Vec<Token>,
    /// Flagged positions in order.
    pub flags: Vec<Flag>,
}

#[derive(Debug)]
struct PendingHereDoc {
    delimiter: String,
    strip_tabs: bool,
    quoted: bool,
}

#[cfg(test)]
thread_local! {
    /// Queue elements copied on this thread, wherever the copy happens.
    static QUEUE_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Written by hand so that the tests can count every copy of a queue element:
// copying the whole queue per token is what made many here-documents on one
// line quadratic.
impl Clone for PendingHereDoc {
    fn clone(&self) -> Self {
        #[cfg(test)]
        QUEUE_COPIES.with(|copies| copies.set(copies.get() + 1));
        Self {
            delimiter: self.delimiter.clone(),
            strip_tabs: self.strip_tabs,
            quoted: self.quoted,
        }
    }
}

/// The here-documents of the current line whose bodies are still to be read.
/// Entries are never removed, only passed (`head`), so a snapshot is two
/// numbers and restoring it costs nothing however many here-documents a line
/// has. It is deliberately not `Clone`: copying the queue per token is what
/// made many here-documents on one line quadratic.
#[derive(Debug, Default)]
struct Pending {
    items: Vec<PendingHereDoc>,
    head: usize,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.head >= self.items.len()
    }

    fn push(&mut self, item: PendingHereDoc) {
        self.items.push(item);
    }

    fn pop_front(&mut self) -> Option<PendingHereDoc> {
        let item = self.items.get(self.head)?.clone();
        self.head += 1;
        Some(item)
    }

    fn clear(&mut self) {
        self.head = self.items.len();
    }

    fn mark(&self) -> (usize, usize) {
        // A snapshot is two numbers: no element is copied.
        (self.items.len(), self.head)
    }

    fn restore(&mut self, (len, head): (usize, usize)) {
        self.items.truncate(len);
        self.head = head;
    }
}

/// What the cursor must know about the grammar position of the next token to
/// refuse a `(` the shells read in more than one way. Only the two list
/// drivers (top level and nested list) set it, before every token; the default
/// refuses a `(` everywhere it is not certain.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Position {
    /// A command starts here (no leading redirection, no word before it, not
    /// in a `case` head or pattern list): the only place a `(` is read.
    pub(super) command_start: bool,
}

/// What [`Lexer::unread`] restores.
#[derive(Debug, Clone)]
struct Snapshot {
    pos: usize,
    pending: (usize, usize),
    heredoc_due: bool,
    expect_delimiter: Option<bool>,
}

/// The cursor.
pub struct Lexer<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    /// Exclusive end of what the cursor reads (the input, or a range read a
    /// second time).
    limit: usize,
    /// The dialects being followed.
    dialects: DialectSet,
    depth: u32,
    heredoc_depth: u32,
    flags: Vec<Flag>,
    pending: Pending,
    /// The newline that ends a line with here-documents was read: their bodies
    /// come next.
    heredoc_due: bool,
    /// `<<` (`Some(false)`) or `<<-` (`Some(true)`) was read: the next word is
    /// the delimiter.
    expect_delimiter: Option<bool>,
    before_last: Option<Snapshot>,
    /// Bytes consumed, re-reads counted again; the tests read it through
    /// [`Lexer::work`] to check the linear bound.
    work: usize,
    /// What ends the nested list being read, if any.
    closer: Option<list::Closer>,
    /// A `(` operator has been read: a subshell may be open at the top level
    /// (a `(` in a pattern list or a function definition is refused).
    paren_seen: bool,
    /// The grammar position of the next token, see [`Position`].
    position: Position,
    /// Where the last redirection operator ended: a `#` right there is refused,
    /// because the shells disagree on `>#x` (a syntax error in most, a seek
    /// operator in ksh93) and none reads a comment there.
    redirect_end: Option<usize>,
    /// Set when a parser drives the cursor: nested lists are read as trees.
    parse: Option<ParseState>,
    /// What the enclosing text tells the list or expansion read now; saved
    /// and restored as one unit around each nesting level.
    nest: Nesting,
    /// Inside `"…"`: a backslash before `"` in backticks is removed too.
    in_double_quotes: bool,
    /// Subshells the parser is inside of (in parser mode this stands in for
    /// `paren_seen`).
    subshells: usize,
    /// Set when the dialects being followed disagree: the sets to read the
    /// current list element with, one by one.
    split: Option<Vec<DialectSet>>,
    /// Set while a word is read that holds a part the dialects being
    /// followed refuse.
    refused: bool,
    /// See [`Lexer::take_refused_body`].
    refused_body: Option<Token>,
    /// Nested lists read so far, by the offset they start at.
    memo: HashMap<usize, Vec<Memo>>,
    /// The parser's compound bodies read so far, by the offset they start at.
    pub(crate) body_memo: HashMap<usize, Vec<BodyMemo>>,
    /// Trees restricted to fewer dialects, each made once.
    pub(crate) restricted: Restricted,
    /// Where a construct ends when the commands in it are not read (see
    /// `unread_end`), by the offset of its `(` or `{`.
    unread_ends: HashMap<usize, Option<usize>>,
}

/// The facts about the enclosing text that a nested list or expansion needs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Nesting {
    /// A here-document of an enclosing line waits for its body (parser mode):
    /// a newline inside the nested list read now is refused, because the
    /// shells disagree where the body starts.
    outer_heredocs: bool,
    /// The text being read began inside `"…"` (set by `outside_quotes`, for
    /// every expansion read there). A nested list keeps it only for a
    /// `${ …; }` body: a `"` right after the `}` that closes that body ends
    /// the enclosing quotes, not a word.
    brace_in_quotes: bool,
    /// The text being read is inside a parameter expansion within double
    /// quotes, not inside a command list in it.
    quoted_expansion: bool,
}

/// What the parser lets the cursor know: the nesting budget.
#[derive(Debug, Clone, Copy)]
struct ParseState {
    max_depth: usize,
    depth: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(input: &'a str, dialects: DialectSet) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
            limit: input.len(),
            dialects,
            depth: 0,
            heredoc_depth: 0,
            flags: Vec::new(),
            pending: Pending::default(),
            heredoc_due: false,
            expect_delimiter: None,
            before_last: None,
            work: 0,
            closer: None,
            paren_seen: false,
            position: Position::default(),
            redirect_end: None,
            parse: None,
            nest: Nesting::default(),
            in_double_quotes: false,
            subshells: 0,
            split: None,
            refused: false,
            refused_body: None,
            memo: HashMap::new(),
            body_memo: HashMap::new(),
            restricted: Restricted::default(),
            unread_ends: HashMap::new(),
        }
    }

    /// A cursor for the parser: substitutions are read as trees, a `(` glued
    /// to the first word of a command is left to the parser (function names,
    /// array assignments) and `&>` is read per dialect. `depth` of `max_depth`
    /// nested commands and substitutions are allowed.
    pub(crate) fn for_parser(
        input: &'a str,
        dialects: DialectSet,
        max_depth: usize,
        depth: usize,
    ) -> Self {
        let mut lexer = Self::new(input, dialects);
        lexer.parse = Some(ParseState { max_depth, depth });
        lexer
    }

    /// A cursor over `text`, which the shell derives from this cursor's input
    /// (the unescaped body of backticks). It carries the whole nesting state,
    /// so a nesting level that goes through it counts against the same caps;
    /// the caller adds its [`Lexer::work`] back.
    pub(crate) fn child<'t>(&self, text: &'t str) -> Lexer<'t> {
        Lexer {
            depth: self.depth,
            heredoc_depth: self.heredoc_depth,
            parse: self.parse,
            subshells: self.subshells,
            closer: self.closer,
            position: self.position,
            nest: Nesting {
                outer_heredocs: self.nest.outer_heredocs || !self.pending.is_empty(),
                brace_in_quotes: false,
                quoted_expansion: false,
            },
            ..Lexer::new(text, self.dialects)
        }
    }

    /// Tells the cursor whether the next token starts a command.
    pub(crate) fn set_command_start(&mut self, command_start: bool) {
        self.position = Position { command_start };
    }

    /// The next byte without consuming it or skipping blanks.
    pub(crate) fn peek_raw(&self) -> Option<u8> {
        self.peek()
    }

    /// Consumes one byte (the parser reads `((` this way).
    pub(crate) fn bump_raw(&mut self) {
        self.bump();
    }

    /// The parser is inside a subshell `( … )` (or not any more).
    pub(crate) fn set_subshells(&mut self, open: usize) {
        self.subshells = open;
    }

    pub(crate) fn subshells(&self) -> usize {
        self.subshells
    }

    /// Whether a subshell may be open: the parser knows; the tokenizer alone
    /// assumes one once it read a `(`.
    fn in_subshell(&self) -> bool {
        if self.parse.is_some() {
            self.subshells > 0
        } else {
            self.paren_seen
        }
    }

    /// Enters one nesting level; false when the cap is exceeded.
    pub(crate) fn enter_nesting(&mut self) -> bool {
        match &mut self.parse {
            Some(state) if state.depth >= state.max_depth => false,
            Some(state) => {
                state.depth += 1;
                true
            }
            None => true,
        }
    }

    pub(crate) fn leave_nesting(&mut self) {
        if let Some(state) = &mut self.parse {
            state.depth = state.depth.saturating_sub(1);
        }
    }

    /// Tokenizes `input` completely with the built-in list driver (which
    /// follows `case` statements, subshells and groups like the parser would).
    pub fn tokenize(input: &'a str, dialects: DialectSet) -> Tokenized {
        let mut lexer = Self::new(input, dialects);
        let tokens = lexer.top_level();
        Tokenized {
            tokens,
            flags: lexer.take_flags(),
        }
    }

    /// The byte offset of the cursor.
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// The text from `from` to where this lexer stops reading: the end of
    /// the input, or of the text between backticks.
    pub(crate) fn text_from(&self, from: usize) -> &'a str {
        self.input.get(from..self.limit).unwrap_or("")
    }

    /// The text this cursor reads.
    pub fn input(&self) -> &'a str {
        self.input
    }

    /// Bytes consumed so far (re-reads count again, also in child cursors).
    pub(crate) fn work(&self) -> usize {
        self.work
    }

    /// Flagged positions found so far, in order, once each.
    pub fn take_flags(&mut self) -> Vec<Flag> {
        let mut flags = std::mem::take(&mut self.flags);
        flags.sort_unstable();
        flags.dedup();
        flags
    }

    /// Puts the last token back, so it can be read again in another mode. Only
    /// the last token can be un-read; a second call without a token in
    /// between does nothing.
    pub fn unread(&mut self) {
        let Some(snapshot) = self.before_last.take() else {
            return;
        };
        self.pos = snapshot.pos;
        self.pending.restore(snapshot.pending);
        self.heredoc_due = snapshot.heredoc_due;
        self.expect_delimiter = snapshot.expect_delimiter;
    }

    /// The next token in `mode`. At the end of the input it yields
    /// [`TokenKind::Eof`] forever. After a [`TokenKind::Error`] other than a
    /// dialect split or a dialect syntax error the cursor is
    /// at the end, so the list modes yield `Eof`; the explicit modes
    /// (arithmetic, parameter) report their error again.
    pub fn next_token(&mut self, mode: Mode<'_>) -> Token {
        if self.depth == 0 {
            self.before_last = Some(Snapshot {
                pos: self.pos,
                pending: self.pending.mark(),
                heredoc_due: self.heredoc_due,
                expect_delimiter: self.expect_delimiter,
            });
        }
        let blanks_first = matches!(mode, Mode::Normal | Mode::CasePattern) && !self.heredoc_due;
        if blanks_first {
            self.skip_blanks();
        }
        let start = self.pos;
        match self.token(mode) {
            Ok(token) => token,
            Err(reason) => {
                // The parser reads on after these.
                if !matches!(reason, LexError::DialectSplit | LexError::DialectSyntax) {
                    self.abandon();
                }
                Token {
                    kind: TokenKind::Error(reason),
                    span: Span::new(start, self.pos),
                }
            }
        }
    }

    /// Consumes the rest of the input, after a form that cannot be read:
    /// nothing behind it is read as commands or here-document bodies.
    pub(crate) fn abandon(&mut self) {
        while self.pos < self.limit {
            self.bump();
        }
        self.pending.clear();
        self.heredoc_due = false;
        self.expect_delimiter = None;
    }

    // ---- cursor primitives -------------------------------------------------

    fn peek(&self) -> Option<u8> {
        self.peek_at(0)
    }

    fn peek_at(&self, ahead: usize) -> Option<u8> {
        let at = self.pos + ahead;
        (at < self.limit).then(|| self.bytes[at])
    }

    /// Consumes one character (all its bytes) and returns its first byte.
    /// This is the only place bytes are consumed, so every byte is counted
    /// and checked for flags here (rewinds move the cursor without it).
    fn bump(&mut self) -> Option<u8> {
        let first = self.peek()?;
        let len = if first < 0x80 {
            if chars::is_flagged_ascii(first) {
                self.flags.push(Flag {
                    pos: self.pos,
                    kind: crate::token::FlagKind::Control,
                });
            }
            1
        } else {
            // The input is a `&str` and the cursor stays on character
            // boundaries, so a lead byte starts a whole character.
            let c = self.input[self.pos..].chars().next().unwrap_or('\u{fffd}');
            if let Some(kind) = chars::flag_of(c) {
                self.flags.push(Flag {
                    pos: self.pos,
                    kind,
                });
            }
            c.len_utf8()
        };
        self.pos += len;
        self.work += len;
        Some(first)
    }

    fn bump_if(&mut self, byte: u8) -> bool {
        (self.peek() == Some(byte)) && self.bump().is_some()
    }

    fn bump_n(&mut self, count: usize) {
        for _ in 0..count {
            self.bump();
        }
    }

    /// Moves the cursor back to `to` (a rewind, see the module comment).
    fn rewind(&mut self, to: usize) {
        debug_assert!(to <= self.pos);
        self.pos = to;
    }

    fn skip_blanks(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.bump();
        }
    }

    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.depth >= MAX_DEPTH {
            return Err(LexError::NestingTooDeep);
        }
        self.depth += 1;
        let result = read(self);
        self.depth -= 1;
        result
    }

    /// Runs `read` on `from..to` (read a second time), then puts the cursor on
    /// `after`.
    fn reread<T>(
        &mut self,
        from: usize,
        to: usize,
        after: usize,
        read: impl FnOnce(&mut Self) -> Res<T>,
    ) -> Res<T> {
        let saved_limit = std::mem::replace(&mut self.limit, to);
        self.rewind(from);
        let result = read(self);
        self.limit = saved_limit;
        self.pos = after;
        result
    }

    // ---- tokens ------------------------------------------------------------

    fn token(&mut self, mode: Mode<'_>) -> Res<Token> {
        match mode {
            Mode::HereDocBody {
                delimiter,
                strip_tabs,
                quoted,
            } => return self.dialect_body(delimiter, strip_tabs, quoted),
            Mode::Arithmetic => return self.arithmetic_command(),
            Mode::Parameter => return self.parameter_command(),
            Mode::Normal | Mode::CasePattern => {}
        }
        if self.heredoc_due {
            if let Some(next) = self.pending.pop_front() {
                self.heredoc_due = !self.pending.is_empty();
                return self.dialect_body(&next.delimiter, next.strip_tabs, next.quoted);
            }
            self.heredoc_due = false;
        }
        loop {
            self.skip_blanks();
            let start = self.pos;
            let Some(byte) = self.peek() else {
                if self.expect_delimiter.is_some() {
                    return Err(LexError::AmbiguousHereDocDelimiter);
                }
                if !self.pending.is_empty() {
                    return Err(LexError::UnterminatedHereDoc);
                }
                return Ok(self.make(TokenKind::Eof, start));
            };
            self.refuse_continued_word_start()?;
            self.refuse_subscripted_fd_name()?;
            let fd = if matches!(byte, b'0'..=b'9' | b'{') {
                self.fd_prefix()?
            } else {
                None
            };
            let kind = match byte {
                b'\n' => {
                    self.bump();
                    self.heredoc_due = !self.pending.is_empty();
                    TokenKind::Newline
                }
                b'#' if self.redirect_end == Some(self.pos) => {
                    // `>#x`, `<#x`, `2>&#x`: the shells disagree (syntax
                    // error in most, seek operator in ksh93); read as a
                    // comment it would hide the rest of the line.
                    return Err(LexError::AmbiguousConstruct);
                }
                b'#' => {
                    while !matches!(self.peek(), None | Some(b'\n')) {
                        self.bump();
                    }
                    TokenKind::Comment
                }
                b'&' if self.peek_at(1) == Some(b'>') => self.amp_great()?,
                b'(' if !self.position.command_start => {
                    // A `(` where no command starts (an argument, after a
                    // name, in a `case` head or pattern): a glob word, a
                    // function definition or a syntax error, depending on
                    // the shell.
                    return Err(LexError::AmbiguousConstruct);
                }
                b';' | b'&' | b'|' | b'(' | b')' => TokenKind::Operator(self.operator()?),
                b'<' | b'>' if self.peek_at(1) != Some(b'(') => {
                    TokenKind::Redirect(self.redirect(None)?)
                }
                _ if fd.is_some() => {
                    let (fd, len) = fd.unwrap_or((RedirectFd::Number(Span::new(start, start)), 0));
                    self.bump_n(len);
                    TokenKind::Redirect(self.redirect(Some(fd))?)
                }
                _ => match self.word_token(start, mode)? {
                    Some(kind) => kind,
                    None => continue,
                },
            };
            if self.expect_delimiter.is_some() && !matches!(kind, TokenKind::Word(_)) {
                // `<<` followed by an operator, a redirection or a newline:
                // the delimiter is a later word, which the shells read
                // differently.
                return Err(LexError::AmbiguousHereDocDelimiter);
            }
            if let TokenKind::Redirect(redirect) = &kind {
                if matches!(
                    redirect.op,
                    RedirectOp::HereDoc | RedirectOp::HereDocStripTabs
                ) {
                    self.expect_delimiter = Some(redirect.op == RedirectOp::HereDocStripTabs);
                }
            }
            return Ok(self.make(kind, start));
        }
    }

    /// The word (or the `{`/`}` operator) at the cursor; `None` when it was
    /// only a line continuation between words. A function of its own so that
    /// the word's temporaries are not part of the frame of `token`, which
    /// every nested substitution passes through.
    #[inline(never)]
    fn word_token(&mut self, start: usize, mode: Mode<'_>) -> Res<Option<TokenKind>> {
        let word = self.dialect_word()?;
        if self.pos == start {
            // No byte consumed: refuse instead of looping.
            return Err(LexError::AmbiguousConstruct);
        }
        if word
            .parts
            .iter()
            .all(|p| matches!(p.kind, crate::token::PartKind::LineContinuation))
        {
            // `\<newline>` between words is blank space.
            return Ok(None);
        }
        self.refuse_hidden_reserved_word(&word)?;
        self.after_word(&word)?;
        Ok(Some(match self.brace_operator(&word, mode) {
            Some(op) => TokenKind::Operator(op),
            None => TokenKind::Word(word),
        }))
    }

    fn make(&self, kind: TokenKind, start: usize) -> Token {
        Token {
            kind,
            span: Span::new(start, self.pos),
        }
    }

    /// A word that is exactly `{` or `}` is a reserved-word candidate.
    fn brace_operator(&self, word: &Word, mode: Mode<'_>) -> Option<Operator> {
        if mode == Mode::CasePattern || word.parts.len() != 1 || word.span.len() != 1 {
            return None;
        }
        match word.span.slice(self.input)? {
            "{" => Some(Operator::LBrace),
            "}" => Some(Operator::RBrace),
            _ => None,
        }
    }

    /// Fails when a `\<newline>` at the cursor, once the shell has removed
    /// it, is followed by a byte that continues the token being read. The
    /// shell removes continuations before it recognizes any token; the
    /// tokenizer reads what is written, so it would split an operator or a
    /// `$`-form the shell reads as one.
    fn refuse_continuation_before(&self, continues: impl Fn(u8) -> bool) -> Res<()> {
        let mut at = 0;
        while self.peek_at(at) == Some(b'\\') && self.peek_at(at + 1) == Some(b'\n') {
            at += 2;
        }
        if at > 0 && self.peek_at(at).is_some_and(continues) {
            return Err(LexError::LineContinuation);
        }
        Ok(())
    }

    /// The text of `word` without its line continuations: the text the shell
    /// recognizes reserved words in. Every part counts with its source text,
    /// so quoted or expanded parts never equal a reserved word.
    pub(super) fn text_without_continuations(&self, word: &Word) -> String {
        word.parts
            .iter()
            .filter(|p| !matches!(p.kind, crate::token::PartKind::LineContinuation))
            .map(|p| p.span.slice(self.input).unwrap_or(""))
            .collect()
    }

    /// A word that is a reserved word once its continuations are removed
    /// (`ca\<newline>se`) is that reserved word for the shell.
    fn refuse_hidden_reserved_word(&self, word: &Word) -> Res<()> {
        if !word
            .parts
            .iter()
            .any(|p| matches!(p.kind, crate::token::PartKind::LineContinuation))
        {
            return Ok(());
        }
        if list::RESERVED_WORDS.contains(&self.text_without_continuations(word).as_str()) {
            return Err(LexError::LineContinuation);
        }
        Ok(())
    }

    /// Fails when continuations at the start of a word hide a `#` (a comment
    /// for the shell) or sit inside, before or after the descriptor of a
    /// redirection (`2\<newline>>`, `{fd\<newline>}>`, `\<newline>2>`): the
    /// shell joins them and redirects that descriptor.
    fn refuse_continued_word_start(&self) -> Res<()> {
        let mut at = self.skip_continuations(0);
        let continued_start = at > 0;
        if continued_start && self.peek_at(at) == Some(b'#') {
            return Err(LexError::LineContinuation);
        }
        let mut continued = continued_start;
        match self.peek_at(at) {
            Some(b'0'..=b'9') => {
                while self.peek_at(at).is_some_and(|b| b.is_ascii_digit()) {
                    at = self.next_joined(at, &mut continued);
                }
            }
            Some(b'{') => {
                at = self.next_joined(at, &mut continued);
                while self.peek_at(at).is_some_and(is_name_byte) {
                    at = self.next_joined(at, &mut continued);
                }
                if self.peek_at(at) != Some(b'}') {
                    return Ok(());
                }
                at = self.next_joined(at, &mut continued);
            }
            _ => return Ok(()),
        }
        if continued
            && matches!(self.peek_at(at), Some(b'<' | b'>'))
            && self.peek_at(at + 1) != Some(b'(')
        {
            return Err(LexError::LineContinuation);
        }
        Ok(())
    }

    /// The offset from the cursor after the `\<newline>` pairs that start at
    /// `at`.
    fn skip_continuations(&self, mut at: usize) -> usize {
        while self.peek_at(at) == Some(b'\\') && self.peek_at(at + 1) == Some(b'\n') {
            at += 2;
        }
        at
    }

    /// The offset of the byte after the one at `at`, as the shell sees it;
    /// sets `continued` when a continuation stands in between.
    fn next_joined(&self, at: usize, continued: &mut bool) -> usize {
        let after = self.skip_continuations(at + 1);
        *continued |= after > at + 1;
        after
    }

    fn operator(&mut self) -> Res<Operator> {
        let first = self.bump().unwrap_or(b';');
        match first {
            b'&' => self.refuse_continuation_before(|b| matches!(b, b'&' | b'>'))?,
            b'|' => self.refuse_continuation_before(|b| matches!(b, b'|' | b'&'))?,
            b';' => self.refuse_continuation_before(|b| matches!(b, b';' | b'&'))?,
            _ => {}
        }
        let second = self.peek();
        let (op, extra) = match (first, second) {
            (b'&', Some(b'&')) => (Operator::AndIf, 1),
            (b'&', _) => (Operator::Amp, 0),
            (b'|', Some(b'|')) => (Operator::OrIf, 1),
            (b'|', Some(b'&')) => (Operator::PipeAmp, 1),
            (b'|', _) => (Operator::Pipe, 0),
            (b';', Some(b';')) if self.peek_at(1) == Some(b'&') => (Operator::DoubleSemiAmp, 2),
            (b';', Some(b';')) => {
                self.bump();
                self.refuse_continuation_before(|b| b == b'&')?;
                return Ok(Operator::DoubleSemi);
            }
            (b';', Some(b'&')) => (Operator::SemiAmp, 1),
            (b';', _) => (Operator::Semi, 0),
            (b'(', _) => {
                self.paren_seen = true;
                (Operator::LParen, 0)
            }
            _ => (Operator::RParen, 0),
        };
        self.bump_n(extra);
        Ok(op)
    }

    /// `&>` or `&>>` at the cursor. The tokenizer alone refuses it: only the
    /// parser can read it both ways.
    fn amp_great(&mut self) -> Res<TokenKind> {
        if self.parse.is_none() {
            return Err(LexError::AmbiguousConstruct);
        }
        self.refuse_continuation_before(|b| b == b'>')?;
        let mut at = 2;
        let append = self.peek_at(at) == Some(b'>');
        at += usize::from(append);
        // `&>&`, `&>|`, `&>(`: no dialect table for what follows.
        if matches!(
            self.peek_at(at),
            Some(b'&' | b'|' | b'(' | b'>' | b'<' | b'\\')
        ) {
            return Err(LexError::AmbiguousConstruct);
        }
        let (point, op) = if append {
            (Divergence::AmpDoubleGreat, RedirectOp::AppendErr)
        } else {
            (Divergence::AmpGreat, RedirectOp::OutErr)
        };
        match self.reading(point)? {
            Reading::Extension => {
                self.bump_n(at);
                self.redirect_end = Some(self.pos);
                Ok(TokenKind::Redirect(Redirect { op, fd: None }))
            }
            Reading::Background => {
                self.bump();
                Ok(TokenKind::Operator(Operator::Amp))
            }
            Reading::Coprocess | Reading::Plain | Reading::SyntaxError => {
                self.bump_n(at);
                Err(LexError::DialectSyntax)
            }
        }
    }

    /// The redirection operator at the cursor (`<` and `>` forms; see
    /// [`Lexer::amp_great`] for `&>`).
    fn redirect(&mut self, fd: Option<RedirectFd>) -> Res<Redirect> {
        let first = self.bump().unwrap_or(b'<');
        self.refuse_continuation_before(|b| matches!(b, b'<' | b'>' | b'&' | b'|' | b'-' | b'('))?;
        let op = match first {
            b'<' => match self.peek() {
                Some(b'<') => {
                    self.bump();
                    self.refuse_continuation_before(|b| matches!(b, b'<' | b'-'))?;
                    if self.bump_if(b'<') {
                        if self.variant(Divergence::HereString)? != Reading::Extension {
                            return Err(LexError::DialectSyntax);
                        }
                        RedirectOp::HereString
                    } else if self.bump_if(b'-') {
                        RedirectOp::HereDocStripTabs
                    } else {
                        RedirectOp::HereDoc
                    }
                }
                Some(b'&') => {
                    self.bump();
                    RedirectOp::DupIn
                }
                Some(b'>') => {
                    self.bump();
                    RedirectOp::ReadWrite
                }
                _ => RedirectOp::In,
            },
            _ => match self.peek() {
                Some(b'>') => {
                    self.bump();
                    RedirectOp::Append
                }
                Some(b'&') => {
                    self.bump();
                    RedirectOp::DupOut
                }
                Some(b'|') => {
                    self.bump();
                    RedirectOp::Clobber
                }
                _ => RedirectOp::Out,
            },
        };
        self.redirect_end = Some(self.pos);
        Ok(Redirect { op, fd })
    }

    /// `{name[subscript]}` directly before a redirect operator: bash 5.2 and
    /// later evaluate the subscript as arithmetic (a command in it runs) and
    /// redirect the descriptor it names; other shells read a word and then the
    /// redirection. The subscript is not parsed: a bounded flat scan (4096
    /// bytes, up to the end of the input) refuses at any `}` directly followed
    /// by `<` or `>` (not `<(`/`>(`), and also when the cap is reached. The
    /// cap keeps the work linear: without it every such word could scan the
    /// whole rest of the input.
    ///
    /// The shell removes line continuations before it reads the word, so one
    /// rule covers every position: a `{name[` word with a continuation before
    /// it, anywhere up to a `}`, or directly after that `}` is refused
    /// whatever follows (ADR 0184).
    fn refuse_subscripted_fd_name(&self) -> Res<()> {
        let mut at = self.skip_continuations(0);
        let mut continued = at > 0;
        if self.peek_at(at) != Some(b'{') {
            return Ok(());
        }
        at = self.next_joined(at, &mut continued);
        let name_start = at;
        while self.peek_at(at).is_some_and(is_name_byte) {
            at = self.next_joined(at, &mut continued);
        }
        if at == name_start || self.peek_at(at) != Some(b'[') {
            return Ok(());
        }
        const SCAN_CAP: usize = 4096;
        at = self.next_joined(at, &mut continued);
        while at < SCAN_CAP {
            let Some(byte) = self.peek_at(at) else {
                return Ok(());
            };
            let after = self.next_joined(at, &mut continued);
            // `<(` with a continuation inside stays refused: the `(` is
            // looked for in the text as written.
            if byte == b'}'
                && (continued
                    || (matches!(self.peek_at(after), Some(b'<' | b'>'))
                        && self.peek_at(after + 1) != Some(b'(')))
            {
                return Err(LexError::AmbiguousConstruct);
            }
            at = after;
        }
        Err(LexError::AmbiguousConstruct)
    }

    /// Digits or `{name}` directly before `<` or `>`: the descriptor and the
    /// number of bytes it takes. Only looks ahead over the descriptor itself.
    /// A continuation between the descriptor and the operator is refused: the
    /// shell removes it and redirects that descriptor. So is a `{name}` with a
    /// `.` or a non-ASCII character, which only some shells take as a name.
    fn fd_prefix(&mut self) -> Res<Option<(RedirectFd, usize)>> {
        let start = self.pos;
        let operator_at = |mut at: usize| -> Res<bool> {
            let mut continued = false;
            while self.peek_at(at) == Some(b'\\') && self.peek_at(at + 1) == Some(b'\n') {
                at += 2;
                continued = true;
            }
            let is_operator =
                matches!(self.peek_at(at), Some(b'<' | b'>')) && self.peek_at(at + 1) != Some(b'(');
            if continued && is_operator {
                return Err(LexError::LineContinuation);
            }
            Ok(is_operator && !continued)
        };
        let mut at = 0usize;
        if self.peek().is_some_and(|b| b == b'{') {
            at = 1;
            while self.peek_at(at).is_some_and(is_name_byte) {
                at += 1;
            }
            if at == 1 || self.peek_at(at) != Some(b'}') || !operator_at(at + 1)? {
                return Ok(None);
            }
            if self
                .input
                .as_bytes()
                .get(start + 1..start + at)
                .is_some_and(has_foreign_name_byte)
            {
                // DIALECT: bash reads a word here, other shells a descriptor.
                return Err(LexError::AmbiguousConstruct);
            }
            if self.variant(Divergence::NamedDescriptor)? != Reading::Extension {
                return Ok(None);
            }
            return Ok(Some((
                RedirectFd::Name(Span::new(start + 1, start + at)),
                at + 1,
            )));
        }
        while self.peek_at(at).is_some_and(|b| b.is_ascii_digit()) {
            at += 1;
        }
        if at == 0 || !operator_at(at)? {
            return Ok(None);
        }
        Ok(Some((RedirectFd::Number(Span::new(start, start + at)), at)))
    }

    /// Registers the word after `<<` / `<<-` as a here-document delimiter.
    fn after_word(&mut self, word: &Word) -> Res<()> {
        if let Some(strip_tabs) = self.expect_delimiter.take() {
            let (delimiter, quoted) = heredoc::delimiter_of(self.input, word)?;
            self.pending.push(PendingHereDoc {
                delimiter,
                strip_tabs,
                quoted,
            });
        }
        Ok(())
    }

    // ---- explicit modes ------------------------------------------------------

    /// [`Mode::Arithmetic`].
    fn arithmetic_command(&mut self) -> Res<Token> {
        let start = self.pos;
        if self.peek() == Some(b')') && self.peek_at(1) == Some(b')') {
            self.bump_n(2);
            return Ok(self.make(TokenKind::Operator(Operator::DoubleRParen), start));
        }
        if self.peek().is_none() {
            return Err(LexError::UnterminatedArithmetic);
        }
        let parts = self.arithmetic_body()?;
        let span = Span::new(start, self.pos);
        Ok(self.make(TokenKind::Word(Word { span, parts }), start))
    }

    /// [`Mode::Parameter`].
    fn parameter_command(&mut self) -> Res<Token> {
        let start = self.pos;
        if self.peek() == Some(b'}') {
            self.bump();
            return Ok(self.make(TokenKind::Operator(Operator::RBrace), start));
        }
        if self.peek().is_none() {
            return Err(LexError::UnterminatedParameter);
        }
        let parts = self.parameter_argument(b'}', expansion::Ctx::ParamUnquoted)?;
        let span = Span::new(start, self.pos);
        Ok(self.make(TokenKind::Word(Word { span, parts }), start))
    }
}
