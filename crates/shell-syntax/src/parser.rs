//! Parser: reads the tokens in one pass and builds the syntax tree
//! ([`crate::ast`]).
//!
//! The parser drives the tokenizer ([`Lexer`]) itself, because the grammar
//! position decides how a token is read (`case` patterns, `((…))`, a `(` at
//! the start of a command). Substitutions inside words are parsed in the same
//! pass: the tokenizer hands the cursor to a nested parser when it meets
//! `$(`, `<(`, `>(` or a backtick, and the result is a tree in the word part.
//! Compound commands inside them, and anything after the end of a compound
//! command, are read like at the top level (ADR 0184 lifts the refusals of
//! ADR 0179 for them).
//!
//! The parser never fails. Where it cannot read the text it puts an
//! [`Opaque`] node with the reason and the span, and goes on after it: after a
//! syntax error at the next token, after a form that cannot be read (by the
//! tokenizer, or a subscript or array value whose end the shells see
//! differently) at the end. A substitution nested too deep, or one
//! the tokenizer cannot read, ends the input in one opaque node; a compound
//! command nested too deep recovers. Nothing is dropped silently.
//!
//! Shell dialects: where they read the text differently at a point listed in
//! [`crate::dialect`], the list element is read once per reading and the
//! results become an [`Alt`](crate::ast::Alt) node (module `fork`). Other forms
//! that dialects read differently are kept unread as
//! [`OpaqueReason::Ambiguous`] or refused by the tokenizer.

mod bodies;
mod command;
mod compound;
mod fork;
mod list;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_dialects;
#[cfg(test)]
mod tests_properties;
#[cfg(test)]
mod tests_table;

use std::collections::VecDeque;

use crate::ast::walk::attach_here_documents;
use crate::ast::{Opaque, OpaqueReason, Program};
use crate::dialect::DialectSet;
use crate::lexer::{Lexer, Mode};
use crate::span::Span;
use crate::token::{HereDocBody, LexError, Operator, RedirectOp, Token, TokenKind, Word};

/// The nesting of substitutions and compound commands the parser follows by
/// default; the filter's `MAX_SUBSTITUTION_DEPTH`.
pub const DEFAULT_MAX_DEPTH: usize = 32;

/// What [`parse`] needs to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseOptions {
    /// Nesting of substitutions and compound commands beyond which the parser
    /// yields [`OpaqueReason::TooDeep`] instead of reading on.
    pub max_depth: usize,
    pub dialects: DialectSet,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            max_depth: DEFAULT_MAX_DEPTH,
            dialects: DialectSet::ALL_POSIX_LIKE,
        }
    }
}

/// Parses `input` into a tree. It never fails: what it cannot read is an
/// [`Opaque`] node.
pub fn parse(input: &str, options: &ParseOptions) -> Program {
    parse_with_work(input, options).0
}

/// [`parse`] and the number of bytes the tokenizer consumed (re-reads
/// counted), to check that the work is linear.
pub(crate) fn parse_with_work(input: &str, options: &ParseOptions) -> (Program, usize) {
    let (mut program, work) = read_all(input, options);
    fork::refuse_excess_readings(&mut program);
    (program, work)
}

/// [`parse_with_work`] before the lists with too many readings are refused.
fn read_all(input: &str, options: &ParseOptions) -> (Program, usize) {
    let mut lexer = Lexer::for_parser(input, options.dialects, options.max_depth, 0);
    let mut parser = Parser::new(&mut lexer);
    let lists = parser.top_level(&list::Stop::NONE);
    let mut program = Program {
        span: Span::new(0, input.len()),
        dialects: options.dialects,
        lists,
        here_documents: false,
    };
    attach_here_documents(&mut program, &parser.bodies);
    (program, lexer.work())
}

/// [`parse`] and the work counter of the tokenizer.
#[cfg(any(test, feature = "work-counter"))]
pub fn parse_counting(input: &str, options: &ParseOptions) -> (Program, usize) {
    parse_with_work(input, options)
}

pub(crate) use bodies::BodyMemo;

/// What ends a nested list that a substitution holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NestedEnd {
    /// `)`.
    Paren,
    /// `}` at the start of a command.
    Brace,
    /// The end of the text (between backticks).
    Text,
}

/// The commands of a nested list up to its end (a `)` that is consumed, or
/// the end of the text for backticks), read by the tokenizer for a
/// substitution. A form the tokenizer cannot read fails the whole word.
pub(crate) fn nested_program(lexer: &mut Lexer<'_>, end: NestedEnd) -> Result<Program, LexError> {
    let start = lexer.pos();
    let mut parser = Parser::new(lexer);
    let stop = match end {
        NestedEnd::Paren => list::Stop::RPAREN,
        NestedEnd::Brace => list::Stop::RBRACE,
        NestedEnd::Text => list::Stop::NONE,
    };
    let lists = parser.nested_lists(&stop)?;
    finish_nested(parser, lists, start, end)
}

/// The program of a nested list once its lists are read: the closer is
/// consumed and the here-documents are attached. Not part of
/// [`nested_program`] so that its frame, paid once per nesting level, holds
/// only the recursion.
#[inline(never)]
fn finish_nested(
    mut parser: Parser<'_, '_>,
    lists: Vec<crate::ast::List>,
    start: usize,
    end: NestedEnd,
) -> Result<Program, LexError> {
    let end = match (parser.look(false), end) {
        (Class::Op(Operator::RParen), NestedEnd::Paren)
        | (Class::Op(Operator::RBrace), NestedEnd::Brace) => parser.bump().token.span.start,
        (_, NestedEnd::Paren | NestedEnd::Brace) => return Err(LexError::UnterminatedSubstitution),
        (_, NestedEnd::Text) => parser.lex.pos(),
    };
    let mut program = Program {
        span: Span::new(start, end.max(start)),
        dialects: parser.lex.dialects(),
        lists,
        here_documents: false,
    };
    attach_here_documents(&mut program, &parser.bodies);
    Ok(program)
}

/// A token and, for a `<<`, which one of the text it is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tok {
    token: Token,
    slot: usize,
}

/// What a token is, without borrowing the parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class<'a> {
    /// A word; the text of one that can be a reserved word (`if`, `[[`, …).
    Word(Option<&'a str>),
    Op(Operator),
    Redirect,
    Newline,
    Eof,
    Error,
}

/// Why the parser cannot go on with the item it is reading.
#[derive(Debug, Clone)]
struct Failure {
    opaque: Opaque,
    /// Nothing is read after this item (the input is used up): the tokenizer
    /// cannot read on, or the parser refused the rest.
    fatal: bool,
}

type Parse<T> = Result<T, Failure>;

struct Parser<'l, 'a> {
    lex: &'l mut Lexer<'a>,
    input: &'a str,
    /// Tokens read ahead, in the mode that was current when they were read.
    buf: VecDeque<Tok>,
    /// The here-document bodies read so far, in the order of their `<<`.
    bodies: Vec<(HereDocBody, Span)>,
    /// `<<` operators read so far.
    declared: usize,
    /// Where the last consumed token ends.
    last_end: usize,
}

impl<'l, 'a> Parser<'l, 'a> {
    fn new(lex: &'l mut Lexer<'a>) -> Self {
        let input = lex.input();
        let last_end = lex.pos();
        Self {
            lex,
            input,
            buf: VecDeque::new(),
            bodies: Vec::new(),
            declared: 0,
            last_end,
        }
    }

    /// Reads the next token of the tokenizer in `mode`. Comments are
    /// blanks; here-document bodies are kept for the `<<` they belong to.
    fn read(&mut self, mode: Mode<'static>, command_start: bool) -> Tok {
        loop {
            self.lex.set_command_start(command_start);
            let token = self.lex.next_token(mode);
            let mut slot = 0;
            match token.kind {
                TokenKind::Comment => continue,
                TokenKind::HereDocBody(body) => {
                    self.bodies.push((body, token.span));
                    continue;
                }
                TokenKind::Redirect(redirect)
                    if matches!(
                        redirect.op,
                        RedirectOp::HereDoc | RedirectOp::HereDocStripTabs
                    ) =>
                {
                    slot = self.declared;
                    self.declared += 1;
                }
                TokenKind::Error(LexError::DialectSyntax) => {
                    if let Some(Token {
                        kind: TokenKind::HereDocBody(body),
                        span,
                    }) = self.lex.take_refused_body()
                    {
                        self.bodies.push((body, span));
                    }
                }
                _ => {}
            }
            return Tok { token, slot };
        }
    }

    /// Makes sure the token `n` places ahead is read (in `mode`, with the
    /// command-start knowledge `command_start` for it).
    #[inline(never)]
    fn fill(&mut self, n: usize, mode: Mode<'static>, command_start: bool) {
        while self.buf.len() <= n {
            let tok = self.read(mode, command_start);
            self.buf.push_back(tok);
        }
    }

    fn classify(&self, token: &Token) -> Class<'a> {
        match &token.kind {
            TokenKind::Word(word) => Class::Word(keyword(word, self.input)),
            TokenKind::Operator(op) => Class::Op(*op),
            TokenKind::Redirect(_) => Class::Redirect,
            TokenKind::Newline => Class::Newline,
            TokenKind::Eof => Class::Eof,
            TokenKind::Error(_) => Class::Error,
            // Comments and bodies never reach the parser.
            TokenKind::Comment | TokenKind::HereDocBody(_) => Class::Error,
        }
    }

    /// The next token, in normal mode; `command_start` says whether a `(` is
    /// a command here.
    #[inline(never)]
    fn look(&mut self, command_start: bool) -> Class<'a> {
        self.look_in(Mode::Normal, command_start)
    }

    fn look_in(&mut self, mode: Mode<'static>, command_start: bool) -> Class<'a> {
        self.fill(0, mode, command_start);
        self.classify(&self.buf[0].token)
    }

    /// The token after the next one.
    fn look_second(&mut self, command_start: bool) -> Class<'a> {
        self.fill(1, Mode::Normal, command_start);
        self.classify(&self.buf[1].token)
    }

    fn next_span(&self) -> Span {
        self.buf
            .front()
            .map_or(Span::new(self.last_end, self.last_end), |t| t.token.span)
    }

    /// Takes the token `look` showed.
    #[inline(never)]
    fn bump(&mut self) -> Tok {
        let tok = self
            .buf
            .pop_front()
            .unwrap_or_else(|| self.read(Mode::Normal, false));
        self.last_end = tok.token.span.end;
        tok
    }

    /// The word the last `look` showed (a `{` or `}` alone counts as one).
    #[inline(never)]
    fn bump_word(&mut self) -> Word {
        let tok = self.bump();
        word_of(tok.token)
    }

    fn skip_newlines(&mut self, command_start: bool) {
        while self.look(command_start) == Class::Newline {
            self.bump();
        }
    }

    /// Consumes the next token and fails because it does not fit: a stray
    /// closer, a word where the grammar wants none, the end of the input
    /// inside a construct, or what the tokenizer cannot read.
    #[inline(never)]
    fn fail(&mut self) -> Failure {
        self.fill(0, Mode::Normal, false);
        let class = self.classify(&self.buf[0].token);
        if class == Class::Eof {
            let at = self.buf[0].token.span.start;
            return Failure {
                opaque: Opaque {
                    reason: OpaqueReason::UnexpectedEnd,
                    span: Span::new(at, at),
                },
                fatal: false,
            };
        }
        let tok = self.bump();
        match tok.token.kind {
            TokenKind::Error(LexError::DialectSyntax) => Failure {
                opaque: Opaque {
                    reason: OpaqueReason::UnexpectedToken,
                    span: tok.token.span,
                },
                fatal: false,
            },
            TokenKind::Error(error) => Failure {
                opaque: Opaque {
                    reason: if error == LexError::NestingTooDeep {
                        OpaqueReason::TooDeep
                    } else {
                        OpaqueReason::Unreadable(error)
                    },
                    span: tok.token.span,
                },
                fatal: true,
            },
            _ => Failure {
                opaque: Opaque {
                    reason: OpaqueReason::UnexpectedToken,
                    span: tok.token.span,
                },
                fatal: false,
            },
        }
    }

    /// A failure for a form kept unread: the parser goes on after `span`.
    #[inline(never)]
    fn ambiguous(span: Span) -> Failure {
        Failure {
            opaque: Opaque {
                reason: OpaqueReason::Ambiguous,
                span,
            },
            fatal: false,
        }
    }

    /// A failure for a form after which the shells no longer agree where the
    /// next command starts: the rest of the input, from `start`, is one
    /// unreadable item.
    #[inline(never)]
    fn refuse_rest(&mut self, start: usize) -> Failure {
        self.buf.clear();
        self.lex.abandon();
        Failure {
            opaque: Opaque {
                reason: OpaqueReason::Unreadable(LexError::AmbiguousConstruct),
                span: Span::new(start, self.lex.pos()),
            },
            fatal: true,
        }
    }

    /// Whether the next token is a word that holds a line continuation. The
    /// shells remove it before they decide what the word is, which the
    /// structural decisions (assignment, `time` options) cannot follow.
    #[inline(never)]
    fn next_word_has_continuation(&self) -> bool {
        match self.buf.front().map(|tok| &tok.token) {
            Some(Token {
                kind: TokenKind::Word(word),
                ..
            }) => word
                .span
                .slice(self.input)
                .is_some_and(|text| text.contains("\\\n")),
            _ => false,
        }
    }

    /// Runs `read` one nesting level deeper; beyond the cap it fails with
    /// [`OpaqueReason::TooDeep`] at the next token.
    fn nest<T>(&mut self, read: impl FnOnce(&mut Self) -> Parse<T>) -> Parse<T> {
        if !self.lex.enter_nesting() {
            let span = self.next_span();
            return Err(Failure {
                opaque: Opaque {
                    reason: OpaqueReason::TooDeep,
                    span,
                },
                fatal: false,
            });
        }
        let result = read(self);
        self.lex.leave_nesting();
        result
    }
}

/// The text of a word that can be a reserved word: unquoted literal text, or
/// exactly `[[` or `]]` (glob text to `plain_text`).
fn keyword<'i>(word: &Word, input: &'i str) -> Option<&'i str> {
    word.plain_text(input)
        .or_else(|| word.span.slice(input).filter(|t| matches!(*t, "[[" | "]]")))
}

/// The word of a token that the tokenizer reads as a word or as a brace
/// operator.
fn word_of(token: Token) -> Word {
    match token.kind {
        TokenKind::Word(word) => word,
        _ => Word {
            span: token.span,
            parts: vec![crate::token::WordPart {
                kind: crate::token::PartKind::Literal,
                span: token.span,
            }],
        },
    }
}
