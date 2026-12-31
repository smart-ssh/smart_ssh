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
use crate::token::{HereDocBody, LexError, PartKind, TokenKind, WordPart};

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

    /// [`crate::lexer::Lexer::split_where_readings_differ`] as the failure of the step.
    pub(super) fn split_where_readings_differ(
        &mut self,
        parts: &[WordPart],
        check: fn(&[WordPart], &str) -> bool,
    ) -> Parse<()> {
        self.lex
            .split_where_readings_differ(parts, check)
            .map_err(|_| self.split_failure())
    }

    /// [`crate::lexer::Lexer::hides_code_here`] as the failure of the step.
    pub(super) fn hides_code_here(&mut self, parts: &[WordPart]) -> Parse<bool> {
        self.lex
            .hides_code_here(parts)
            .map_err(|_| self.split_failure())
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
                    restrict_word(word, dialects, &mut self.lex.restricted);
                }
            }
            let copied = self.lex.restricted.take_copied();
            self.lex.add_work(copied);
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
        let bodies = merged_bodies(&branches);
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
        self.bodies.truncate(mark.bodies);
        self.bodies.extend(bodies);
        self.lex.set_dialects(outer);
        join(programs, out);
        Ok(more)
    }
}

/// The most distinct commands of the groups a byte may be part of: one per
/// family of shells.
const MAX_READINGS: usize = 3;

/// Points that move where a command starts and points that move where it ends
/// combine to more readings than there are families. A list of the input where
/// that happens is kept unread as a whole, with what follows it up to the next
/// list, so that the here-document bodies it declares are part of it.
pub(super) fn refuse_excess_readings(program: &mut Program) {
    let mut end = program.span.end;
    for list in program.lists.iter_mut().rev() {
        let start = list.span.start;
        if holds_excess_readings(list) {
            *list = unread_list(Span::new(start, end.max(list.span.end)));
        }
        end = start;
    }
}

fn holds_excess_readings(list: &List) -> bool {
    let program = Program {
        span: list.span,
        dialects: DialectSet::ALL_POSIX_LIKE,
        lists: vec![list.clone()],
        here_documents: false,
    };
    // Commands inside a substitution are counted apart from the command that
    // holds them, which covers them.
    let mut spans: Vec<(usize, usize, usize)> = program
        .simple_commands()
        .map(|found| {
            let level = found.path.iter().filter(|k| k.is_substitution()).count();
            (level, found.command.span.start, found.command.span.end)
        })
        .collect();
    spans.sort_unstable();
    spans.dedup();
    // Sorted by level and start: the ends still open at a start cover it.
    let mut open: Vec<usize> = Vec::with_capacity(MAX_READINGS + 1);
    let mut level = 0;
    spans.into_iter().any(|(at, start, end)| {
        if at != level {
            open.clear();
            level = at;
        }
        open.retain(|open_end| *open_end > start);
        open.push(end);
        open.len() > MAX_READINGS
    })
}

fn unread_list(span: Span) -> List {
    let opaque = Opaque {
        reason: OpaqueReason::Ambiguous,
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

/// The here-document bodies the groups read, for the `<<` before the
/// alternative: where the groups read one differently, it holds every reading.
fn merged_bodies(branches: &[Branch]) -> Vec<(HereDocBody, Span)> {
    let count = branches.iter().map(|b| b.bodies.len()).max().unwrap_or(0);
    (0..count)
        .filter_map(|index| {
            let (body, span) = branches.iter().find_map(|b| b.bodies.get(index))?;
            let mut body = body.clone();
            let same = branches
                .iter()
                .all(|b| b.bodies.get(index).is_some_and(|(read, _)| *read == body));
            if !same {
                // A group that stopped before the body reads nothing in it.
                // Groups that read the same parts share one reading.
                let mut readings: Vec<(DialectSet, Vec<WordPart>)> = Vec::new();
                for branch in branches {
                    let read = branch.bodies.get(index);
                    let parts = read.map_or_else(Vec::new, |(read, _)| read.parts.clone());
                    match readings.iter_mut().find(|(_, known)| *known == parts) {
                        Some((set, _)) => *set = set.union(branch.dialects),
                        None => readings.push((branch.dialects, parts)),
                    }
                }
                body.parts = vec![WordPart {
                    kind: PartKind::Alternative(readings),
                    span: body.content,
                }];
            }
            Some((body, *span))
        })
        .collect()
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

/// The one list all groups read, when they differ in a single command of it:
/// that command becomes an [`Alt`] and the rest of the list stands once. A
/// command that holds a tree (a substitution) differs between groups by that
/// tree's dialect set; with more than one differing command the list stays an
/// [`Alt`] as a whole.
fn single_command_alternative(programs: &[(DialectSet, Program)]) -> Option<List> {
    let lists: Vec<&List> = programs
        .iter()
        .map(|(_, program)| match program.lists.as_slice() {
            [list] => Some(list),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let (first, others) = lists.split_first()?;
    let same_shape = |other: &&List| {
        let pipelines = |list: &List| {
            std::iter::once(&list.first)
                .chain(list.rest.iter().map(|tail| &tail.pipeline))
                .map(|p| {
                    (
                        p.span,
                        p.prefixes.clone(),
                        p.pipes.clone(),
                        p.commands.len(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let operators = |list: &List| {
            list.rest
                .iter()
                .map(|tail| (tail.op, tail.op_span))
                .collect::<Vec<_>>()
        };
        first.span == other.span
            && first.terminator == other.terminator
            && operators(first) == operators(other)
            && pipelines(first) == pipelines(other)
    };
    if !others.iter().all(same_shape) {
        return None;
    }
    let mut differing = None;
    for (index, command) in commands(first).enumerate() {
        if others
            .iter()
            .any(|other| commands(other).nth(index) != Some(command))
        {
            if differing.is_some() {
                return None;
            }
            differing = Some((index, command.span()));
        }
    }
    let (index, span) = differing?;
    let mut branches = Vec::with_capacity(programs.len());
    for (dialects, program) in programs {
        let command = commands(program.lists.first()?).nth(index)?;
        if command.span() != span {
            return None;
        }
        let list = List {
            span,
            first: Pipeline {
                span,
                prefixes: Vec::new(),
                commands: vec![command.clone()],
                pipes: Vec::new(),
            },
            rest: Vec::new(),
            terminator: None,
        };
        let branch = Program {
            span,
            dialects: *dialects,
            lists: vec![list],
            here_documents: false,
        };
        branches.push((*dialects, branch));
    }
    let mut joined = (*first).clone();
    let target = std::iter::once(&mut joined.first)
        .chain(joined.rest.iter_mut().map(|tail| &mut tail.pipeline))
        .flat_map(|pipeline| &mut pipeline.commands)
        .nth(index)?;
    *target = Command::Alt(Alt { span, branches });
    Some(joined)
}

fn commands(list: &List) -> impl Iterator<Item = &Command> {
    std::iter::once(&list.first)
        .chain(list.rest.iter().map(|tail| &tail.pipeline))
        .flat_map(|pipeline| &pipeline.commands)
}

/// Appends what the groups read: the lists themselves when they agree, else
/// the one list with an [`Alt`] for the command they differ in, else one list
/// holding an [`Alt`].
fn join(mut programs: Vec<(DialectSet, Program)>, out: &mut Vec<List>) {
    if programs.len() == 1 {
        if let Some((_, program)) = programs.pop() {
            out.extend(program.lists);
        }
        return;
    }
    if let Some(list) = single_command_alternative(&programs) {
        out.push(list);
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
