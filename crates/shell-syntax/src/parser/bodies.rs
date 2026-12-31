//! The body of a compound command, read once per place and set of dialects
//! (ADR 0192). Without that, text behind a closing word that the dialects read
//! differently makes every level of nesting read the levels inside it once per
//! group again.

use std::collections::VecDeque;
use std::sync::Arc;

use super::list::Stop;
use super::{Failure, Parse, Parser, Tok};
use crate::ast::Program;
use crate::dialect::DialectSet;
use crate::lexer::{Checkpoint, Resume, Surroundings};
use crate::span::Span;
use crate::token::HereDocBody;

/// Everything that decides what a body reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Start {
    lexer: Checkpoint,
    surroundings: Surroundings,
    stop: Stop,
    declared: usize,
    bodies: usize,
}

/// What reading a body gave and where it left the parser.
#[derive(Debug)]
pub(crate) struct BodyMemo {
    start: Start,
    outcome: Result<Arc<Program>, Failure>,
    split: Option<Vec<DialectSet>>,
    lexer: Resume,
    buf: VecDeque<Tok>,
    bodies: Vec<(HereDocBody, Span)>,
    declared: usize,
    last_end: usize,
}

impl Parser<'_, '_> {
    /// The body up to a stop token (not consumed). It may be empty (a `case`
    /// clause). A failure is the caller's: the body cannot be read.
    pub(super) fn shared_body(&mut self, stop: &Stop) -> Parse<Arc<Program>> {
        // A token read ahead is not part of what decides the reading.
        if !self.buf.is_empty() {
            return self.read_body(stop);
        }
        let start = Start {
            lexer: self.lex.checkpoint(),
            surroundings: self.lex.surroundings(),
            stop: *stop,
            declared: self.declared,
            bodies: self.bodies.len(),
        };
        let pos = self.lex.pos();
        let known = self
            .lex
            .body_memo
            .get(&pos)
            .and_then(|memos| memos.iter().position(|memo| memo.start == start));
        if let Some(index) = known {
            return self.replay(pos, index);
        }
        let outcome = self.read_body(stop);
        let memo = BodyMemo {
            start,
            outcome: outcome.clone(),
            split: self.lex.pending_split(),
            lexer: self.lex.save(&start.lexer),
            buf: self.buf.clone(),
            bodies: self
                .bodies
                .get(start.bodies..)
                .map_or_else(Vec::new, <[_]>::to_vec),
            declared: self.declared,
            last_end: self.last_end,
        };
        self.lex.body_memo.entry(pos).or_default().push(memo);
        outcome
    }

    /// Puts the parser where reading the body left it.
    fn replay(&mut self, pos: usize, index: usize) -> Parse<Arc<Program>> {
        // The entry is there: `shared_body` just found it.
        let Some(memo) = self.lex.body_memo.get(&pos).and_then(|m| m.get(index)) else {
            return Err(self.fail());
        };
        let (start, lexer, split) = (memo.start.lexer, memo.lexer.clone(), memo.split.clone());
        let outcome = memo.outcome.clone();
        self.buf = memo.buf.clone();
        self.bodies.extend_from_slice(&memo.bodies);
        self.declared = memo.declared;
        self.last_end = memo.last_end;
        self.lex.resume(&start, &lexer);
        if let Some(split) = split {
            self.lex.set_split(split);
        }
        outcome
    }

    /// The lists of a body, read now.
    fn read_body(&mut self, stop: &Stop) -> Result<Arc<Program>, Failure> {
        let declared = self.declared;
        let mut lists = Vec::new();
        loop {
            self.skip_newlines(true);
            let class = self.look(true);
            if stop.stops(class) {
                break;
            }
            self.forked_body_list(stop, &mut lists)?;
        }
        let mut program = self.program_of(lists);
        program.here_documents = self.declared > declared;
        Ok(Arc::new(program))
    }
}
