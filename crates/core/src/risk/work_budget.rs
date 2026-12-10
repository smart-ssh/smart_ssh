//! The work one rating may do is bounded by the length of the command.

/// How much text one rating may take apart: every `classifier::classify_into` call (the
/// command, the code of `-c`/`eval`/runner command lines and the
/// substitutions in it, each level) is charged the length of its text. The
/// budget is [`BASE_WORK_BYTES`] plus [`WORK_BYTES_PER_BYTE`] times the length
/// of the whole command, so the run time is bounded by the length. Harmless
/// nesting charges each level once, at most `MAX_SUBSTITUTION_DEPTH` levels
/// of text that gets shorter, and stays well below it; text that reads the
/// same piece more than one way per level grows exponentially with the depth,
/// and one that needs more is rated `Red`, never by the part that was read.
const BASE_WORK_BYTES: usize = 4096;
/// See [`BASE_WORK_BYTES`].
const WORK_BYTES_PER_BYTE: usize = 16;

/// The text the rating of one command may still take apart.
pub(super) struct WorkBudget {
    left: usize,
}

impl Default for WorkBudget {
    fn default() -> Self {
        Self {
            left: BASE_WORK_BYTES,
        }
    }
}

impl WorkBudget {
    /// The budget for rating `command`, sized by the length of the whole text.
    pub(super) fn for_command(command: &str) -> Self {
        Self {
            left: BASE_WORK_BYTES.saturating_add(command.len().saturating_mul(WORK_BYTES_PER_BYTE)),
        }
    }

    /// Charges the text of one command taken apart; `false` once the budget
    /// is used up.
    pub(super) fn take(&mut self, command: &str) -> bool {
        match self.left.checked_sub(command.len().max(1)) {
            Some(rest) => {
                self.left = rest;
                true
            }
            None => false,
        }
    }
}

pub(super) const WORK_BUDGET_RED_REASON: &str =
    "Das Kommando verschachtelt mehr Kommandos, als die Bewertung sicher auswertet";
pub(super) const SYNTAX_OVERFLOW_RED_REASON: &str =
    "Zu viel Shell-Syntax oder zu viele Kommandos: ein Teil konnte nicht eingestuft werden";
