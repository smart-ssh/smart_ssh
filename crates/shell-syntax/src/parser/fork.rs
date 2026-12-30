//! Reading a stretch of a list once per dialect group and joining the groups
//! again (ADR 0192).
//!
//! A step (one list) that meets a divergence point is undone and read by each
//! group on its own. The list can be one of the input, of a substitution or of
//! the body of a compound command: the innermost one that meets the point, so
//! the command around a body is read once. The groups go on list by list until
//! they all stand at the
//! same offset between two lists, with no here-document pending and the same
//! token read ahead; what follows is read once. A group of a list that is not
//! one of the input and that fails, splits further, ends the list elsewhere or
//! leaves a here-document pending makes the element around the list be read per
//! group. A group's sets only get smaller.

use std::collections::VecDeque;

use super::list::Stop;
use super::{Failure, Opaque, OpaqueReason, Parse, Parser, Tok};
use crate::ast::walk::{attach_here_documents, restrict_word};
use crate::ast::{Alt, Command, List, Pipeline, Program};
use crate::dialect::{DialectSet, Divergence, Reading};
use crate::lexer::{Checkpoint, Resume};
use crate::span::Span;
use crate::token::{HereDocBody, LexError, TokenKind};

/// Whose list is read: decides what happens to a failure in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    /// The input: what cannot be read becomes an opaque command.
    Input,
    /// A substitution: what cannot be read is opaque inside it, unless it
    /// refuses the rest, which fails the word.
    Substitution,
    /// The body of a compound command: a failure is the command's.
    Body,
}

/// Where a list element can be read again from.
struct Mark {
    lexer: Checkpoint,
    buf: VecDeque<Tok>,
    bodies: usize,
    declared: usize,
    last_end: usize,
}

/// One group of dialects on its way through the text.
struct Branch {
    dialects: DialectSet,
    lexer: Resume,
    buf: VecDeque<Tok>,
    bodies: Vec<(HereDocBody, Span)>,
    declared: usize,
    last_end: usize,
    lists: Vec<List>,
    /// It reached the stop token.
    done: bool,
    /// The offset of what it reads next.
    at: usize,
    /// Whether it can be joined at `at`.
    clean: bool,
}

impl Parser<'_, '_> {
    /// The reading of `point`, or the failure that makes the enclosing step
    /// read the element once per group.
    pub(super) fn dialect_reading(&mut self, point: Divergence) -> Parse<Reading> {
        self.lex.reading(point).map_err(|_| self.split_failure())
    }

    /// A construct that only some dialects have; the others fail at it.
    pub(super) fn extension_only(&mut self, point: Divergence) -> Parse<()> {
        match self.dialect_reading(point)? {
            Reading::Extension => Ok(()),
            _ => Err(self.fail()),
        }
    }

    fn split_failure(&self) -> Failure {
        Failure {
            opaque: Opaque {
                reason: OpaqueReason::Unreadable(LexError::DialectSplit),
                span: self.next_span(),
            },
            fatal: true,
        }
    }

    /// [`Parser::step`], read once per dialect group where the dialects
    /// disagree.
    pub(super) fn forked_step(
        &mut self,
        stop: &Stop,
        level: Level,
        out: &mut Vec<List>,
    ) -> Result<bool, LexError> {
        let mark = self.mark();
        let before = out.len();
        let result = self.step(stop, level, out);
        match self.lex.take_split() {
            None => result,
            Some(groups) => {
                out.truncate(before);
                self.fork(&mark, groups, stop, level, out)
            }
        }
    }

    /// [`Parser::list`] in the body of a compound command, read once per
    /// dialect group where the dialects disagree.
    pub(super) fn forked_body_list(&mut self, stop: &Stop, out: &mut Vec<List>) -> Parse<()> {
        let mark = self.mark();
        let before = out.len();
        let result = self.list(stop, out);
        let Some(groups) = self.lex.take_split() else {
            return result;
        };
        out.truncate(before);
        match self.fork(&mark, groups, stop, Level::Body, out) {
            Ok(_) => Ok(()),
            Err(LexError::DialectSplit) => Err(self.split_failure()),
            Err(error) => Err(Failure {
                opaque: Opaque {
                    reason: OpaqueReason::Unreadable(error),
                    span: self.next_span(),
                },
                fatal: true,
            }),
        }
    }

    fn mark(&self) -> Mark {
        Mark {
            lexer: self.lex.checkpoint(),
            buf: self.buf.clone(),
            bodies: self.bodies.len(),
            declared: self.declared,
            last_end: self.last_end,
        }
    }

    fn rewind(&mut self, mark: &Mark) {
        self.lex.restore(&mark.lexer);
        self.buf.clone_from(&mark.buf);
        self.bodies.truncate(mark.bodies);
        self.declared = mark.declared;
        self.last_end = mark.last_end;
    }

    /// Continues where `branch` stands.
    fn enter(&mut self, mark: &Mark, branch: &mut Branch) {
        self.rewind(mark);
        self.lex.resume(&mark.lexer, &branch.lexer);
        self.buf = std::mem::take(&mut branch.buf);
        self.bodies.append(&mut branch.bodies);
        self.declared = branch.declared;
        self.last_end = branch.last_end;
    }

    /// Reads on for `branch` to the next place where no here-document is
    /// pending, and keeps where it stands. Stopping earlier would copy the
    /// pending queue at every switch between branches, which is quadratic for
    /// many here-documents on one line.
    fn advance(
        &mut self,
        mark: &Mark,
        branch: &mut Branch,
        stop: &Stop,
        level: Level,
    ) -> Result<(), LexError> {
        loop {
            branch.done = !self.forked_step(stop, level, &mut branch.lists)?;
            if branch.done || self.lex.no_here_documents_pending() {
                break;
            }
        }
        branch.at = self
            .buf
            .front()
            .map_or_else(|| self.lex.pos(), |next| next.token.span.start);
        branch.clean = self.lex.no_here_documents_pending();
        branch.lexer = self.lex.save(&mark.lexer);
        branch.buf = std::mem::take(&mut self.buf);
        branch.bodies = self.bodies.split_off(mark.bodies.min(self.bodies.len()));
        branch.declared = self.declared;
        branch.last_end = self.last_end;
        Ok(())
    }

    /// A list below the input that one group cannot finish, because it fails or splits
    /// further: the element around the list is read once per group instead,
    /// so that the failure stays in the branch of its group. The partition
    /// handed up always covers all the dialects followed here.
    fn hand_up(
        &mut self,
        mark: &Mark,
        groups: &[DialectSet],
        failed: DialectSet,
        error: LexError,
    ) -> LexError {
        let inner = match error {
            LexError::DialectSplit => self.lex.take_split(),
            _ => None,
        };
        let mut parts: Vec<DialectSet> = groups.iter().copied().filter(|g| *g != failed).collect();
        parts.extend(inner.unwrap_or_else(|| vec![failed]));
        self.rewind(mark);
        self.lex.set_split(parts);
        LexError::DialectSplit
    }

    /// Groups that do not cover the dialects followed, each once, would drop
    /// commands silently: the rest of the input is opaque instead.
    fn refuse_element(
        &mut self,
        mark: &Mark,
        level: Level,
        out: &mut Vec<List>,
    ) -> Result<bool, LexError> {
        self.rewind(mark);
        if level != Level::Input {
            return Err(LexError::AmbiguousConstruct);
        }
        let start = self.next_span().start;
        let failure = self.refuse_rest(start);
        out.push(self.opaque_list(start, 0, failure));
        Ok(false)
    }

    fn fork(
        &mut self,
        mark: &Mark,
        groups: Vec<DialectSet>,
        stop: &Stop,
        level: Level,
        out: &mut Vec<List>,
    ) -> Result<bool, LexError> {
        let outer = mark.lexer.dialects;
        if !partitions(&groups, outer) {
            return self.refuse_element(mark, level, out);
        }
        let mut branches = Vec::with_capacity(groups.len());
        for &dialects in &groups {
            self.rewind(mark);
            self.lex.set_dialects(dialects);
            // A token read ahead may hold trees with alternatives; each group
            // keeps its own only, or the trees double with every level.
            for tok in &mut self.buf {
                if let TokenKind::Word(word) = &mut tok.token.kind {
                    restrict_word(word, dialects);
                }
            }
            let mut branch = Branch {
                dialects,
                lexer: self.lex.save(&mark.lexer),
                buf: VecDeque::new(),
                bodies: Vec::new(),
                declared: 0,
                last_end: 0,
                lists: Vec::new(),
                done: false,
                at: 0,
                clean: false,
            };
            if let Err(error) = self.advance(mark, &mut branch, stop, level) {
                return Err(self.hand_up(mark, &groups, dialects, error));
            }
            branches.push(branch);
        }
        loop {
            let far = branches.iter().map(|b| b.at).max().unwrap_or(0);
            let declared = branches.iter().map(|b| b.declared).max().unwrap_or(0);
            let joined = branches
                .iter()
                .all(|b| b.clean && b.at == far && b.declared == declared)
                // A token read ahead was read by the rules of its group. The
                // parser may only go on with it when all groups read the same.
                && branches.windows(2).all(|pair| pair[0].buf == pair[1].buf);
            if joined || branches.iter().all(|b| b.done) {
                break;
            }
            // The one that is furthest behind reads on.
            let Some(behind) = branches.iter_mut().filter(|b| !b.done).min_by_key(|b| b.at) else {
                break;
            };
            self.enter(mark, behind);
            let dialects = behind.dialects;
            if let Err(error) = self.advance(mark, behind, stop, level) {
                return Err(self.hand_up(mark, &groups, dialects, error));
            }
        }
        let far = branches.iter().map(|b| b.at).max().unwrap_or(0);
        // A body that is still pending would be read after the alternative is
        // built, and no branch would get it.
        if level != Level::Input && branches.iter().any(|b| b.at != far || !b.clean) {
            // The groups end the list at different places: the element around
            // it has to be read per group.
            self.rewind(mark);
            self.lex.set_split(groups);
            return Err(LexError::DialectSplit);
        }
        let more = branches.iter().any(|b| !b.done);
        let mut programs: Vec<(DialectSet, Program)> = Vec::with_capacity(branches.len());
        for mut branch in branches {
            let lists = std::mem::take(&mut branch.lists);
            // The parser goes on where the last branch stands: all stand at
            // the same place.
            self.enter(mark, &mut branch);
            let mut program = self.program_of(lists);
            program.dialects = branch.dialects;
            attach_here_documents(&mut program, &self.bodies);
            match programs.iter_mut().find(|(_, p)| p.lists == program.lists) {
                Some((dialects, same)) => {
                    *dialects = dialects.union(branch.dialects);
                    same.dialects = *dialects;
                }
                None => programs.push((branch.dialects, program)),
            }
        }
        self.lex.set_dialects(outer);
        join(programs, out);
        Ok(more)
    }
}

/// Whether `parts` are non-empty, disjoint and together `whole`.
fn partitions(parts: &[DialectSet], whole: DialectSet) -> bool {
    let mut seen = DialectSet::EMPTY;
    for part in parts {
        if part.is_empty() || !seen.intersection(*part).is_empty() {
            return false;
        }
        seen = seen.union(*part);
    }
    seen == whole
}

/// Appends what the groups read: the lists themselves when they agree, else
/// one list holding an [`Alt`].
fn join(mut programs: Vec<(DialectSet, Program)>, out: &mut Vec<List>) {
    if programs.len() == 1 {
        if let Some((_, program)) = programs.pop() {
            out.extend(program.lists);
        }
        return;
    }
    let start = programs.iter().map(|(_, p)| p.span.start).min();
    let end = programs.iter().map(|(_, p)| p.span.end).max();
    let span = Span::new(start.unwrap_or(0), end.unwrap_or(0));
    out.push(List {
        span,
        first: Pipeline {
            span,
            prefixes: Vec::new(),
            commands: vec![Command::Alt(Alt {
                span,
                branches: programs,
            })],
            pipes: Vec::new(),
        },
        rest: Vec::new(),
        terminator: None,
    });
}
