//! Lists, and-or lists and pipelines.

use super::fork::Level;
use super::{Class, Failure, Parse, Parser};
use crate::ast::{
    AndOrOp, AndOrTail, Command, List, Opaque, OpaqueReason, PipeOp, Pipeline, PipelinePrefix,
    PrefixKind, Program, Terminator, TerminatorKind,
};
use crate::dialect::{Divergence, Reading};
use crate::span::Span;
use crate::token::{LexError, Operator};

/// What ends a list without being part of it: the next token is a closing
/// word at the start of a command, or one of the closing operators.
#[derive(Debug, Clone, Copy)]
pub(super) struct Stop {
    pub(super) words: &'static [&'static str],
    pub(super) rparen: bool,
    pub(super) rbrace: bool,
    /// `;;`, `;&` and `;;&`.
    pub(super) case_end: bool,
}

impl Stop {
    pub(super) const NONE: Stop = Stop::words(&[]);
    pub(super) const RPAREN: Stop = Stop {
        rparen: true,
        ..Stop::NONE
    };
    pub(super) const RBRACE: Stop = Stop {
        rbrace: true,
        ..Stop::NONE
    };
    pub(super) const CASE_BODY: Stop = Stop {
        case_end: true,
        ..Stop::words(&["esac"])
    };

    pub(super) const fn words(words: &'static [&'static str]) -> Stop {
        Stop {
            words,
            rparen: false,
            rbrace: false,
            case_end: false,
        }
    }

    fn stops(&self, class: Class<'_>) -> bool {
        match class {
            Class::Eof => true,
            Class::Word(Some(word)) => self.words.contains(&word),
            Class::Op(Operator::RParen) => self.rparen,
            Class::Op(Operator::RBrace) => self.rbrace,
            Class::Op(Operator::DoubleSemi | Operator::SemiAmp | Operator::DoubleSemiAmp) => {
                self.case_end
            }
            _ => false,
        }
    }
}

/// Reserved words that end or continue a compound command; at the start of a
/// command outside of one they are stray.
pub(super) const CLOSING_WORDS: &[&str] = &["then", "elif", "else", "fi", "do", "done", "esac"];

impl Parser<'_, '_> {
    /// The commands of a body up to a stop token (not consumed). A failure is
    /// the caller's: the body cannot be read.
    pub(super) fn lists(&mut self, stop: &Stop) -> Parse<Vec<List>> {
        let mut lists = Vec::new();
        loop {
            self.skip_newlines(true);
            let class = self.look(true);
            if stop.stops(class) {
                return Ok(lists);
            }
            self.forked_body_list(stop, &mut lists)?;
        }
    }

    /// The body of a compound command: at least one command.
    pub(super) fn body(&mut self, stop: &Stop) -> Parse<Program> {
        let lists = self.lists(stop)?;
        if lists.is_empty() {
            return Err(self.fail());
        }
        Ok(self.program_of(lists))
    }

    /// A body that may be empty (a `case` clause).
    pub(super) fn program_of(&self, lists: Vec<List>) -> Program {
        let span = match (lists.first(), lists.last()) {
            (Some(first), Some(last)) => Span::new(
                first.span.start,
                last.terminator.map_or(last.span.end, |t| t.span.end),
            ),
            _ => Span::new(self.last_end, self.last_end),
        };
        Program {
            span,
            dialects: self.lex.dialects(),
            lists,
        }
    }

    /// The commands of the whole input: what cannot be read becomes an
    /// [`Opaque`] command and the next item is read after it.
    pub(super) fn top_level(&mut self, stop: &Stop) -> Vec<List> {
        let mut lists = Vec::new();
        // At the top level no step fails: what cannot be read is recovered.
        while let Ok(true) = self.forked_step(stop, Level::Input, &mut lists) {}
        lists
    }

    /// Reads the next list, or what cannot be read in its place; `false` at
    /// the stop token. In a substitution, what the tokenizer cannot read and a
    /// refusal of the rest by the parser fail the enclosing word. In the body
    /// of a compound command every failure is returned.
    pub(super) fn step(
        &mut self,
        stop: &Stop,
        level: Level,
        out: &mut Vec<List>,
    ) -> Result<bool, LexError> {
        self.skip_newlines(true);
        if stop.stops(self.look(true)) {
            return Ok(false);
        }
        let start = self.next_span().start;
        let declared = self.declared;
        if let Err(failure) = self.list(stop, out) {
            // A split: the caller reads the element again.
            if self.lex.has_split() {
                return Ok(true);
            }
            // The failure is dropped here: the element around the body is read
            // again per group and fails there.
            if level == Level::Body {
                return Err(LexError::DialectSyntax);
            }
            let nested = level == Level::Substitution;
            match failure.opaque.reason {
                OpaqueReason::Unreadable(error) if nested && failure.fatal => return Err(error),
                OpaqueReason::TooDeep if nested && failure.fatal => {
                    return Err(LexError::NestingTooDeep)
                }
                _ => out.push(self.recovered(start, declared, failure)),
            }
        }
        Ok(true)
    }

    /// The opaque list for a failure; the `;` or `&` that ends the item it
    /// broke is part of it, not another empty command. `declared` is the
    /// number of `<<` read before the item: the bodies of the ones the item
    /// declared are part of it too (no tree holds them, and the commands in
    /// them must not be read as if no shell ran them), so the text up to the
    /// end of the last body is skipped.
    fn recovered(&mut self, start: usize, declared: usize, failure: Failure) -> List {
        if !failure.fatal && matches!(self.look(false), Class::Op(Operator::Semi | Operator::Amp)) {
            self.bump();
        }
        let fatal = failure.fatal;
        let end = if !fatal && self.declared > declared {
            self.skip_here_documents(declared)
        } else {
            0
        };
        self.opaque_list(start, end, failure)
    }

    /// Skips the tokens up to the bodies of the here-documents declared after
    /// the first `declared` ones are read; the end of the last of them.
    fn skip_here_documents(&mut self, declared: usize) -> usize {
        // Looking at a token reads the body that precedes it, so the check
        // comes after the look: that token is the first one after the bodies.
        while self.bodies.len() < self.declared {
            if matches!(self.look(false), Class::Eof | Class::Error)
                || self.bodies.len() >= self.declared
            {
                break;
            }
            self.bump();
        }
        self.bodies
            .iter()
            .skip(declared)
            .map(|(_, span)| span.end)
            .fold(self.last_end, usize::max)
    }

    /// Like [`Parser::top_level`] for a substitution: it ends at the stop
    /// token, and what the tokenizer cannot read, or a refusal of the rest by
    /// the parser, fails the enclosing word.
    pub(super) fn nested_lists(&mut self, stop: &Stop) -> Result<Vec<List>, LexError> {
        let mut lists = Vec::new();
        while self.forked_step(stop, Level::Substitution, &mut lists)? {}
        Ok(lists)
    }

    /// A list with one opaque command for what failed, from `start` to where
    /// the parser resumes, or to `body_end` when that is further (the end of
    /// the here-document bodies the item declared; 0 for none).
    pub(super) fn opaque_list(&self, start: usize, body_end: usize, failure: Failure) -> List {
        let end = failure
            .opaque
            .span
            .end
            .max(self.last_end)
            .max(failure.opaque.span.start)
            .max(body_end);
        let span = Span::new(start.min(failure.opaque.span.start), end);
        let opaque = Opaque {
            reason: failure.opaque.reason,
            span,
        };
        List {
            span,
            first: Pipeline {
                span,
                prefixes: Vec::new(),
                commands: vec![Command::Opaque(opaque)],
                pipes: Vec::new(),
            },
            rest: Vec::new(),
            terminator: None,
        }
    }

    /// `pipeline [(&& | ||) pipeline]… [; | & | newline]`, pushed onto `out`
    /// when it is read. The list does not come back as a return value: that
    /// would add copies of it to the frame of every caller, and the frames of
    /// one nesting level are what the 256 KB stack test bounds.
    pub(super) fn list(&mut self, stop: &Stop, out: &mut Vec<List>) -> Parse<()> {
        let first = self.pipeline()?;
        let mut rest = Vec::new();
        loop {
            let op = match self.look(false) {
                Class::Op(Operator::AndIf) => AndOrOp::And,
                Class::Op(Operator::OrIf) => AndOrOp::Or,
                _ => break,
            };
            let op_span = self.bump().token.span;
            self.skip_newlines(true);
            let pipeline = self.pipeline()?;
            rest.push(AndOrTail {
                op,
                op_span,
                pipeline,
            });
        }
        let end = rest
            .last()
            .map_or(first.span.end, |tail| tail.pipeline.span.end);
        let span = Span::new(first.span.start, end);
        let kind = match self.look(false) {
            Class::Op(Operator::Semi) => Some(TerminatorKind::Semi),
            Class::Op(Operator::Amp) => Some(TerminatorKind::Amp),
            Class::Newline => Some(TerminatorKind::Newline),
            // Read by `pipeline` as the end of the list.
            Class::Op(Operator::PipeAmp)
                if self.dialect_reading(Divergence::PipeAmp)? == Reading::Coprocess =>
            {
                Some(TerminatorKind::Amp)
            }
            class if stop.stops(class) => None,
            // A word, a `(` or a redirection after the end of a compound
            // command, a stray closer, what the tokenizer cannot read.
            _ => return Err(self.fail()),
        };
        let terminator = kind.map(|kind| Terminator {
            kind,
            span: self.bump().token.span,
        });
        out.push(List {
            span,
            first,
            rest,
            terminator,
        });
        Ok(())
    }

    /// After a `!` at `start`: the Korn shells read a `(` right behind it as
    /// the file name pattern `!(…)`, which names a command that the text does
    /// not tell. Their reading is kept unread up to the closing `)`.
    fn refuse_negated_pattern(&mut self, start: usize) -> Parse<()> {
        if !self.paren_follows()
            || self.dialect_reading(Divergence::NegatedGroup)? == Reading::Plain
        {
            return Ok(());
        }
        let group = self.compound()?;
        Err(Self::ambiguous(Span::new(start, group.span.end)))
    }

    /// `[time [-p]] [!] command [(| | |&) command]…`.
    fn pipeline(&mut self) -> Parse<Pipeline> {
        let start = self.next_span().start;
        let mut prefixes = Vec::new();
        loop {
            match self.look(true) {
                Class::Word(Some("!")) => {
                    let span = self.bump().token.span;
                    self.refuse_negated_pattern(span.start)?;
                    prefixes.push(PipelinePrefix {
                        kind: PrefixKind::Bang,
                        span,
                    });
                }
                Class::Word(Some("time")) => {
                    if self.dialect_reading(Divergence::TimeKeyword)? == Reading::Plain {
                        break;
                    }
                    let mut span = self.bump().token.span;
                    let mut posix = false;
                    // The options are read in command position, so that a
                    // compound command after them is.
                    if self.time_option(&mut span, &["-p", "--"])? == Some("-p") {
                        posix = true;
                        self.time_option(&mut span, &["--"])?;
                    }
                    prefixes.push(PipelinePrefix {
                        kind: PrefixKind::Time { posix },
                        span,
                    });
                }
                _ => break,
            }
        }
        let mut commands = Vec::new();
        let mut pipes = Vec::new();
        let lone_time = !prefixes.is_empty()
            && prefixes
                .iter()
                .all(|prefix| matches!(prefix.kind, PrefixKind::Time { .. }))
            && matches!(
                self.look(true),
                Class::Newline
                    | Class::Eof
                    | Class::Op(
                        Operator::Semi | Operator::Amp | Operator::RParen | Operator::RBrace
                    )
            );
        if !lone_time {
            loop {
                commands.push(self.command()?);
                let with_stderr = match self.look(false) {
                    Class::Op(Operator::Pipe) => false,
                    Class::Op(Operator::PipeAmp) => {
                        match self.dialect_reading(Divergence::PipeAmp)? {
                            Reading::Extension => true,
                            // It ends the list: `list` takes it as terminator.
                            Reading::Coprocess => break,
                            Reading::Background | Reading::Plain | Reading::SyntaxError => {
                                return Err(self.fail())
                            }
                        }
                    }
                    _ => break,
                };
                let span = self.bump().token.span;
                pipes.push(PipeOp { with_stderr, span });
                self.skip_newlines(true);
                // Some shells read a `!` here as the negation, bash reads a
                // command word (DIALECT).
                if self.look(true) == Class::Word(Some("!")) {
                    let span = self.bump().token.span;
                    return Err(Self::ambiguous(span));
                }
            }
        }
        let end = commands
            .last()
            .map(Command::span)
            .or_else(|| prefixes.last().map(|prefix| prefix.span))
            .map_or(start, |span| span.end);
        Ok(Pipeline {
            span: Span::new(start, end),
            prefixes,
            commands,
            pipes,
        })
    }

    /// Consumes the next word if it is one of `accepted` (extending `span` over
    /// it) and returns it; the word after `time` is read in command position.
    /// A word with a line continuation is unreadable: the shell removes it
    /// before it looks for the options.
    fn time_option(
        &mut self,
        span: &mut Span,
        accepted: &[&'static str],
    ) -> Parse<Option<&'static str>> {
        let class = self.look(true);
        if self.next_word_has_continuation() {
            let at = self.bump().token.span;
            return Err(Self::ambiguous(at));
        }
        let Class::Word(Some(word)) = class else {
            return Ok(None);
        };
        let Some(option) = accepted.iter().find(|option| **option == word) else {
            return Ok(None);
        };
        span.end = self.bump().token.span.end;
        Ok(Some(*option))
    }
}
