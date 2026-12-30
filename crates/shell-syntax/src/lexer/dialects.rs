//! What the cursor keeps for the dialect groups (ADR 0192): the reading at a
//! divergence point, the states a list element is read again from and the
//! memo of nested lists.

use super::{Lexer, PendingHereDoc, Res};
use crate::ast::Program;
use crate::dialect::{readings, DialectSet, Divergence, Reading};
use crate::token::{LexError, Word};

/// A nested list that was read, so that reading the text around it again does
/// not read it again.
#[derive(Debug)]
pub(super) struct Memo {
    dialects: DialectSet,
    program: Program,
    end: usize,
}

/// The cursor state a list element can be read again from. The here-documents
/// declared before it stay in the queue.
#[derive(Debug, Clone, Copy)]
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
#[derive(Debug)]
pub(crate) struct Resume {
    state: Checkpoint,
    declared: Vec<PendingHereDoc>,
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

    /// [`Lexer::word`]. A word with a part the dialects being followed refuse
    /// is read to its end and then fails as a whole.
    pub(super) fn dialect_word(&mut self) -> Res<Word> {
        let outer = std::mem::take(&mut self.refused);
        let word = self.word();
        if std::mem::replace(&mut self.refused, outer) {
            word?;
            return Err(LexError::DialectSyntax);
        }
        word
    }

    pub(crate) fn take_split(&mut self) -> Option<Vec<DialectSet>> {
        self.split.take()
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

    pub(crate) fn restore(&mut self, to: &Checkpoint) {
        self.pos = to.pos;
        self.pending.restore(to.pending);
        self.heredoc_due = to.heredoc_due;
        self.expect_delimiter = to.expect_delimiter;
        self.redirect_end = to.redirect_end;
        self.paren_seen = to.paren_seen;
        self.subshells = to.subshells;
        self.dialects = to.dialects;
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

    /// The nested list that starts at the cursor: `read` once, and taken from
    /// the memo when the text around it is read again.
    pub(super) fn memoized(
        &mut self,
        read: impl FnOnce(&mut Self) -> Res<Program>,
    ) -> Res<Program> {
        let start = self.pos;
        if let Some(memo) = self.memo.get(&start) {
            if self.dialects.is_subset_of(memo.dialects) {
                let program = crate::ast::walk::restrict(&memo.program, self.dialects);
                self.pos = memo.end;
                return Ok(program);
            }
        }
        let program = read(self)?;
        if self.split.is_none() {
            let memo = Memo {
                dialects: self.dialects,
                program: program.clone(),
                end: self.pos,
            };
            self.memo.insert(start, memo);
        }
        Ok(program)
    }
}
