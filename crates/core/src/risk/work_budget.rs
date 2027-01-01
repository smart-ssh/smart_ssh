//! The work all path checks of one command may spend together.

use super::lexical_path::normalize_path;

/// Work (bytes of paths built, normalised and matched) before the checks give
/// up and ask, so a long crafted command cannot stall the classifier.
const WORK_BUDGET: usize = 4_000_000;

/// Fixed cost charged per path matched, on top of its length.
pub(super) const MATCH_COST: usize = 32;

/// Counts the work of one command (shared by all its segments and nested code
/// strings); `spend` is false once the budget is gone.
pub(super) struct WorkBudget {
    rest: std::cell::Cell<usize>,
    exhausted: std::cell::Cell<bool>,
}

impl Default for WorkBudget {
    fn default() -> Self {
        Self {
            rest: std::cell::Cell::new(WORK_BUDGET),
            exhausted: std::cell::Cell::new(false),
        }
    }
}

impl WorkBudget {
    pub(super) fn spend(&self, amount: usize) -> bool {
        match self.rest.get().checked_sub(amount.max(1)) {
            Some(rest) => {
                self.rest.set(rest);
                true
            }
            None => {
                self.rest.set(0);
                self.exhausted.set(true);
                false
            }
        }
    }

    /// Was any work refused? Then the command is not fully checked.
    pub(super) fn exhausted(&self) -> bool {
        self.exhausted.get()
    }

    /// Normalises `path`, charged once more for every `..` and `//`: a word
    /// made of them is no ordinary argument, so it uses up the budget and
    /// asks. `None` once the budget is gone.
    pub(super) fn normalized(&self, path: &str) -> Option<String> {
        let passes = 1 + path.matches("..").count() + path.matches("//").count();
        self.spend(path.len().saturating_mul(passes))
            .then(|| normalize_path(path))
    }
}
