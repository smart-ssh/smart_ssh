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
//! - to give up `$((` as arithmetic and read it as `$(` + `(`; the work of
//!   failed attempts is charged to a budget of the input length, and using it
//!   up is an error (`LexError::WorkBudget`), so the total work stays below a
//!   small multiple of the input length,
//! - to end a here-document body at `EOF)` inside `$(…)`, one `)` back.
//!
//! Where the shell would read another command than the tokenizer (a line
//! continuation inside an operator, constructs the list driver cannot follow)
//! the tokenizer reports an `Error` token instead (ADR 0178).
//!
//! Nested substitutions are tokenized in the same pass: a word part holds the
//! tokens inside `$(…)`, `<(…)`, `` `…` `` and `${ …; }`; a small list driver
//! ([`list`]) tracks what it needs to find their end (`case` patterns,
//! subshells, groups).
//!
//! Where the shell dialects diverge the code says `DIALECT` (sub-issue #1988).

mod chars;
mod expansion;
mod heredoc;
mod list;
mod word;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_properties;

use crate::dialect::DialectSet;
use crate::span::Span;
use crate::token::{
    Flag, LexError, Operator, Redirect, RedirectFd, RedirectOp, Token, TokenKind, Word,
};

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

#[derive(Debug, Clone)]
struct PendingHereDoc {
    delimiter: String,
    strip_tabs: bool,
    quoted: bool,
}

/// The here-documents of the current line whose bodies are still to be read.
/// Entries are never removed, only passed (`head`), so a snapshot is two
/// numbers and restoring it costs nothing however many here-documents a line
/// has.
#[derive(Debug, Clone, Default)]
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
        (self.items.len(), self.head)
    }

    fn restore(&mut self, (len, head): (usize, usize)) {
        self.items.truncate(len);
        self.head = head;
    }
}

/// What [`Lexer::unread`] restores.
#[derive(Debug, Clone, Default)]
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
    before_last: Snapshot,
    /// Bytes consumed, re-reads counted again. Budgets the re-reads of failed
    /// `$((` attempts; the tests read it through [`Lexer::work`].
    work: usize,
    /// Work spent in failed `$((` attempts so far.
    wasted: usize,
    /// What ends the nested list being read, if any.
    closer: Option<list::Closer>,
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
            before_last: Snapshot::default(),
            work: 0,
            wasted: 0,
            closer: None,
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

    /// The text this cursor reads.
    pub fn input(&self) -> &'a str {
        self.input
    }

    /// Bytes consumed so far (re-reads count again).
    #[cfg(any(test, feature = "work-counter"))]
    pub fn work(&self) -> usize {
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
    /// the last token can be un-read, and only once.
    pub fn unread(&mut self) {
        let snapshot = std::mem::take(&mut self.before_last);
        self.pos = snapshot.pos;
        self.pending.restore(snapshot.pending);
        self.heredoc_due = snapshot.heredoc_due;
        self.expect_delimiter = snapshot.expect_delimiter;
    }

    /// The next token in `mode`. After [`TokenKind::Error`] and at the end of
    /// the input it yields [`TokenKind::Eof`] forever.
    pub fn next_token(&mut self, mode: Mode<'_>) -> Token {
        if self.depth == 0 {
            self.before_last = Snapshot {
                pos: self.pos,
                pending: self.pending.mark(),
                heredoc_due: self.heredoc_due,
                expect_delimiter: self.expect_delimiter,
            };
        }
        let blanks_first = matches!(mode, Mode::Normal | Mode::CasePattern) && !self.heredoc_due;
        if blanks_first {
            self.skip_blanks();
        }
        let start = self.pos;
        match self.token(mode) {
            Ok(token) => token,
            Err(reason) => {
                while self.pos < self.limit {
                    self.bump();
                }
                self.pending.clear();
                self.heredoc_due = false;
                self.expect_delimiter = None;
                Token {
                    kind: TokenKind::Error(reason),
                    span: Span::new(start, self.pos),
                }
            }
        }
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
    /// This is the only place the cursor advances, so every byte is counted
    /// and checked for flags here.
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
            } => return self.heredoc_body(delimiter, strip_tabs, quoted),
            Mode::Arithmetic => return self.arithmetic_command(),
            Mode::Parameter => return self.parameter_command(),
            Mode::Normal | Mode::CasePattern => {}
        }
        if self.heredoc_due {
            if let Some(next) = self.pending.pop_front() {
                self.heredoc_due = !self.pending.is_empty();
                return self.heredoc_body(&next.delimiter, next.strip_tabs, next.quoted);
            }
            self.heredoc_due = false;
        }
        loop {
            self.skip_blanks();
            let start = self.pos;
            let Some(byte) = self.peek() else {
                if !self.pending.is_empty() {
                    return Err(LexError::UnterminatedHereDoc);
                }
                return Ok(self.make(TokenKind::Eof, start));
            };
            let fd = if matches!(byte, b'0'..=b'9' | b'{') {
                self.fd_prefix()
            } else {
                None
            };
            let kind = match byte {
                b'\n' => {
                    self.bump();
                    self.heredoc_due = !self.pending.is_empty();
                    TokenKind::Newline
                }
                b'#' => {
                    while !matches!(self.peek(), None | Some(b'\n')) {
                        self.bump();
                    }
                    TokenKind::Comment
                }
                b'&' if self.peek_at(1) == Some(b'>') => TokenKind::Redirect(self.redirect(None)?),
                b';' | b'&' | b'|' | b'(' | b')' => TokenKind::Operator(self.operator()?),
                b'<' | b'>' if self.peek_at(1) != Some(b'(') => {
                    TokenKind::Redirect(self.redirect(None)?)
                }
                _ if fd.is_some() => {
                    let (fd, len) = fd.unwrap_or((RedirectFd::Number(Span::new(start, start)), 0));
                    self.bump_n(len);
                    TokenKind::Redirect(self.redirect(Some(fd))?)
                }
                _ => {
                    let word = self.word()?;
                    if word
                        .parts
                        .iter()
                        .all(|p| matches!(p.kind, crate::token::PartKind::LineContinuation))
                    {
                        // `\<newline>` between words is blank space.
                        continue;
                    }
                    self.refuse_hidden_reserved_word(&word)?;
                    self.after_word(&word)?;
                    match self.brace_operator(&word, mode) {
                        Some(op) => TokenKind::Operator(op),
                        None => TokenKind::Word(word),
                    }
                }
            };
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

    /// A word made of the parts of a reserved word with a continuation inside
    /// (`ca\<newline>se`) is that reserved word for the shell.
    fn refuse_hidden_reserved_word(&self, word: &Word) -> Res<()> {
        const RESERVED: &[&str] = &[
            "if", "then", "else", "elif", "fi", "do", "done", "case", "esac", "for", "while",
            "until", "select", "in", "function", "coproc", "time", "{", "}", "[[", "]]", "!",
        ];
        use crate::token::PartKind;
        if !word
            .parts
            .iter()
            .any(|p| matches!(p.kind, PartKind::LineContinuation))
        {
            return Ok(());
        }
        let mut text = String::new();
        for part in &word.parts {
            match part.kind {
                PartKind::LineContinuation => {}
                PartKind::Literal => text.push_str(part.span.slice(self.input).unwrap_or("")),
                _ => return Ok(()),
            }
        }
        if RESERVED.contains(&text.as_str()) {
            return Err(LexError::LineContinuation);
        }
        Ok(())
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
            (b'(', _) => (Operator::LParen, 0),
            _ => (Operator::RParen, 0),
        };
        self.bump_n(extra);
        Ok(op)
    }

    /// The redirection operator at the cursor (`<`, `>`, `&>` forms).
    fn redirect(&mut self, fd: Option<RedirectFd>) -> Res<Redirect> {
        let first = self.bump().unwrap_or(b'<');
        self.refuse_continuation_before(|b| matches!(b, b'<' | b'>' | b'&' | b'|' | b'-' | b'('))?;
        let op = match first {
            b'&' => {
                self.bump_if(b'>');
                self.refuse_continuation_before(|b| b == b'>')?;
                if self.bump_if(b'>') {
                    RedirectOp::AppendErr
                } else {
                    RedirectOp::OutErr
                }
            }
            b'<' => match self.peek() {
                Some(b'<') => {
                    self.bump();
                    self.refuse_continuation_before(|b| matches!(b, b'<' | b'-'))?;
                    if self.bump_if(b'<') {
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
        Ok(Redirect { op, fd })
    }

    /// Digits or `{name}` directly before `<` or `>`: the descriptor and the
    /// number of bytes it takes. Only looks ahead over the descriptor itself.
    fn fd_prefix(&self) -> Option<(RedirectFd, usize)> {
        let start = self.pos;
        let mut at = 0usize;
        let after_digits = |at: usize| {
            self.peek_at(at)
                .is_some_and(|b| b == b'<' || b == b'>')
                .then_some(())
                .filter(|()| self.peek_at(at + 1) != Some(b'('))
        };
        if self.peek()? == b'{' {
            at = 1;
            while self
                .peek_at(at)
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                at += 1;
            }
            if at == 1 || self.peek_at(at) != Some(b'}') {
                return None;
            }
            after_digits(at + 1)?;
            return Some((RedirectFd::Name(Span::new(start + 1, start + at)), at + 1));
        }
        while self.peek_at(at).is_some_and(|b| b.is_ascii_digit()) {
            at += 1;
        }
        if at == 0 {
            return None;
        }
        after_digits(at)?;
        Some((RedirectFd::Number(Span::new(start, start + at)), at))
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
        let parts = self.arithmetic_body(false)?;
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
