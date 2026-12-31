//! What the cursor keeps for the dialect groups (ADR 0192): the reading at a
//! divergence point, the states a list element is read again from and the
//! memo of nested lists.

use std::sync::Arc;

use super::{list, Lexer, Nesting, PendingHereDoc, Res};
use crate::ast::Program;
use crate::dialect::{readings, DialectSet, Divergence, Reading};
use crate::token::{hides_arithmetic_code, LexError, PartKind, Token, TokenKind, Word, WordPart};

/// What reading a nested list at one offset gave, so that reading the text
/// around it again does not read it again. Entries are per set of dialects:
/// without that, every level of nesting reads the levels inside it once per
/// group again. Failures and splits are kept as well. The tree is shared, so
/// keeping and reusing it copies nothing.
#[derive(Debug)]
pub(super) struct Memo {
    dialects: DialectSet,
    outcome: Result<Arc<Program>, (LexError, Option<Vec<DialectSet>>)>,
    end: usize,
}

/// The cursor state a list element can be read again from. The here-documents
/// declared before it stay in the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Checkpoint {
    pos: usize,
    pending: (usize, usize),
    heredoc_due: bool,
    expect_delimiter: Option<bool>,
    redirect_end: Option<usize>,
    paren_seen: bool,
    subshells: usize,
    pub(crate) dialects: DialectSet,
}

/// The cursor state after a branch read some elements from a [`Checkpoint`].
#[derive(Debug, Clone)]
pub(crate) struct Resume {
    state: Checkpoint,
    declared: Vec<PendingHereDoc>,
}

/// See [`Lexer::surroundings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Surroundings {
    depth: usize,
    heredoc_depth: u32,
    closer: Option<list::Closer>,
    nest: Nesting,
}

impl Lexer<'_> {
    pub(crate) fn dialects(&self) -> DialectSet {
        self.dialects
    }

    pub(crate) fn set_dialects(&mut self, dialects: DialectSet) {
        self.dialects = dialects;
    }

    /// The reading of `point` for the dialects being followed. When they
    /// disagree it records the groups and fails with
    /// [`LexError::DialectSplit`].
    pub(crate) fn reading(&mut self, point: Divergence) -> Res<Reading> {
        let mut found = readings(point, self.dialects);
        let first = found.next();
        if let (Some((set, reading)), None) = (first, found.next()) {
            debug_assert_eq!(set, self.dialects);
            return Ok(reading);
        }
        self.split = Some(readings(point, self.dialects).map(|(set, _)| set).collect());
        Err(LexError::DialectSplit)
    }

    /// [`Lexer::reading`] for a point inside a word or an operator. The
    /// tokenizer alone follows no dialect and reads the extension.
    pub(super) fn variant(&mut self, point: Divergence) -> Res<Reading> {
        if self.parse.is_none() {
            return Ok(Reading::Extension);
        }
        self.reading(point)
    }

    /// Fails like [`Lexer::reading`] when `check` answers differently for the
    /// readings of a [`PartKind::Alternative`] in `parts`: the element is then
    /// read per group, so that what one reading is refused for stays in its
    /// branch.
    pub(crate) fn split_where_readings_differ(
        &mut self,
        parts: &[WordPart],
        check: fn(&[WordPart], &str) -> bool,
    ) -> Res<()> {
        for part in parts {
            let PartKind::Alternative(readings) = &part.kind else {
                continue;
            };
            let mut answers = readings.iter().map(|(_, read)| check(read, self.input));
            let first = answers.next();
            if answers.any(|answer| Some(answer) != first) {
                self.split = Some(readings.iter().map(|(set, _)| *set).collect());
                return Err(LexError::DialectSplit);
            }
        }
        Ok(())
    }

    /// [`hides_arithmetic_code`], split where the readings of a part disagree.
    pub(crate) fn hides_code_here(&mut self, parts: &[WordPart]) -> Res<bool> {
        self.split_where_readings_differ(parts, hides_arithmetic_code)?;
        Ok(hides_arithmetic_code(parts, self.input))
    }

    /// Asks whether the dialects followed refuse the part at `point`; if so,
    /// the word it is in is marked as refused.
    pub(super) fn refused_part(&mut self, point: Divergence) -> Res<bool> {
        let refused = self.variant(point)? == Reading::SyntaxError;
        self.refused |= refused;
        Ok(refused)
    }

    /// [`Lexer::word`]. A word with a part the dialects being followed refuse
    /// is read to its end and then fails as a whole.
    pub(super) fn dialect_word(&mut self) -> Res<Word> {
        self.unless_refused(Self::word)
    }

    /// [`Lexer::heredoc_body`], failing like [`Lexer::dialect_word`] when the
    /// body holds a part the dialects being followed refuse. The body was read
    /// all the same: an empty one is kept for [`Lexer::take_refused_body`], so
    /// that the bodies after it still belong to their own `<<`.
    pub(super) fn dialect_body(
        &mut self,
        delimiter: &str,
        strip_tabs: bool,
        quoted: bool,
    ) -> Res<Token> {
        let mut read = None;
        let result = self.unless_refused(|lexer| {
            let token = lexer.heredoc_body(delimiter, strip_tabs, quoted)?;
            read = Some(token.clone());
            Ok(token)
        });
        if let (Err(LexError::DialectSyntax), Some(mut token)) = (&result, read) {
            if let TokenKind::HereDocBody(body) = &mut token.kind {
                body.parts.clear();
            }
            self.refused_body = Some(token);
        }
        result
    }

    /// The body of the here-document that was just refused, without its
    /// parts.
    pub(crate) fn take_refused_body(&mut self) -> Option<Token> {
        self.refused_body.take()
    }

    /// Runs `read` and fails with [`LexError::DialectSyntax`] after it when it
    /// met a part the dialects being followed refuse.
    fn unless_refused<T>(&mut self, read: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        let outer = std::mem::take(&mut self.refused);
        let result = read(self);
        if std::mem::replace(&mut self.refused, outer) {
            result?;
            return Err(LexError::DialectSyntax);
        }
        result
    }

    pub(crate) fn take_split(&mut self) -> Option<Vec<DialectSet>> {
        self.split.take()
    }

    pub(crate) fn pending_split(&self) -> Option<Vec<DialectSet>> {
        self.split.clone()
    }

    /// Counts work done outside the cursor (trees copied).
    pub(crate) fn add_work(&mut self, work: usize) {
        self.work += work;
    }

    pub(crate) fn has_split(&self) -> bool {
        self.split.is_some()
    }

    /// Passes a split on to the element around the list that found it.
    pub(crate) fn set_split(&mut self, parts: Vec<DialectSet>) {
        self.split = Some(parts);
    }

    pub(crate) fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            pos: self.pos,
            pending: self.pending.mark(),
            heredoc_due: self.heredoc_due,
            expect_delimiter: self.expect_delimiter,
            redirect_end: self.redirect_end,
            paren_seen: self.paren_seen,
            subshells: self.subshells,
            dialects: self.dialects,
        }
    }

    /// What besides a [`Checkpoint`] decides how a list is read: the nesting
    /// depth, the list around it and what the enclosing text tells it.
    pub(crate) fn surroundings(&self) -> Surroundings {
        Surroundings {
            depth: self.parse.map_or(0, |state| state.depth),
            heredoc_depth: self.heredoc_depth,
            closer: self.closer,
            nest: self.nest,
        }
    }

    pub(crate) fn restore(&mut self, to: &Checkpoint) {
        self.pending.restore(to.pending);
        self.restore_cursor(to);
        self.before_last = None;
    }

    pub(crate) fn save(&self, since: &Checkpoint) -> Resume {
        Resume {
            state: self.checkpoint(),
            declared: self
                .pending
                .items
                .get(since.pending.0..)
                .map_or_else(Vec::new, <[_]>::to_vec),
        }
    }

    pub(crate) fn resume(&mut self, since: &Checkpoint, from: &Resume) {
        self.restore(since);
        self.pending.items.extend_from_slice(&from.declared);
        self.restore_cursor(&from.state);
    }

    fn restore_cursor(&mut self, to: &Checkpoint) {
        self.pos = to.pos;
        self.pending.head = to.pending.1;
        self.heredoc_due = to.heredoc_due;
        self.expect_delimiter = to.expect_delimiter;
        self.redirect_end = to.redirect_end;
        self.paren_seen = to.paren_seen;
        self.subshells = to.subshells;
        self.dialects = to.dialects;
    }

    /// Whether no here-document waits for its body.
    pub(crate) fn no_here_documents_pending(&self) -> bool {
        self.pending.is_empty() && !self.heredoc_due
    }

    /// The nested list that starts at the cursor: `read` once per set of
    /// dialects, and taken from the memo when the text around it is read again.
    /// What one set read does not serve another one: a smaller set would need
    /// a copy of the tree at every level of nesting.
    pub(super) fn memoized(
        &mut self,
        read: impl FnOnce(&mut Self) -> Res<Program>,
    ) -> Res<Arc<Program>> {
        let (start, dialects) = (self.pos, self.dialects);
        let known = self
            .memo
            .get(&start)
            .and_then(|memos| memos.iter().find(|memo| memo.dialects == dialects));
        if let Some(memo) = known {
            self.pos = memo.end;
            return match &memo.outcome {
                Ok(program) => Ok(Arc::clone(program)),
                Err((error, split)) => {
                    self.split.clone_from(split);
                    Err(*error)
                }
            };
        }
        let outcome = match read(self) {
            Ok(program) => Ok(Arc::new(program)),
            Err(error) => Err((error, self.split.clone())),
        };
        let result = match &outcome {
            Ok(program) => Ok(Arc::clone(program)),
            Err((error, _)) => Err(*error),
        };
        if result.is_err() || self.split.is_none() {
            let memo = Memo {
                dialects,
                outcome,
                end: self.pos,
            };
            self.memo.entry(start).or_default().push(memo);
        }
        result
    }
}
