//! The work budget of one `evaluate()`.

/// How many commands one `evaluate()` may evaluate: [`BASE_EVALUATIONS`] plus
/// one for every byte of the text (every command, code or substitution read
/// out of the text counts one). Harmless nesting costs at most one evaluation
/// per two bytes (`( ( ls ) )`, `$($(ls))`), so it stays well below the
/// budget; text that reads the same piece more than one way per level grows
/// exponentially with the depth and ends in the bound. A command that needs
/// more is denied like one that nests too deeply, never rated by the part
/// that was read.
///
/// The budget bounds the number of evaluations, not the work of each one.
/// That is bounded by the length of the text, which the length limit caps.
/// Only a command up to `compound::ANALYSIS_MAX_BYTES` is read behind shell
/// syntax at all, so the evaluations of a longer one are those of 0.8.0.
pub(super) const BASE_EVALUATIONS: usize = 256;

thread_local! {
    /// Evaluations left for the `evaluate()` running on this thread (the
    /// evaluation is synchronous from the top-level call to the result, so
    /// one counter per thread is one per `evaluate()`).
    static EVALUATIONS_LEFT: std::cell::Cell<usize> = const { std::cell::Cell::new(BASE_EVALUATIONS) };
    /// The budget the running `evaluate()` started with.
    static EVALUATIONS_START: std::cell::Cell<usize> = const { std::cell::Cell::new(BASE_EVALUATIONS) };
    /// Whether the running `evaluate()` reads the commands behind shell
    /// syntax: decided once, by the length of the whole text.
    static COMPOUND_ANALYSIS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Evaluations the running `evaluate()` has used so far (for tests that
/// bound the work by a count instead of by time).
#[cfg(test)]
pub(super) fn evaluations_used() -> usize {
    EVALUATIONS_START.get() - EVALUATIONS_LEFT.get()
}

/// Whether the running `evaluate()` reads the commands behind shell syntax
/// (see `compound::within_analysis_limit`); the same for every nested piece.
pub(in crate::filter) fn compound_analysis() -> bool {
    COMPOUND_ANALYSIS.get()
}

/// Counts one evaluation of `command`; `false` once the budget of the running
/// `evaluate()` is used up. A top-level call (`depth == 0`) starts a new
/// budget, sized by the text, and decides whether the commands behind shell
/// syntax are read.
pub(super) fn take_evaluation(command: &str, depth: usize) -> bool {
    if depth == 0 {
        let budget = BASE_EVALUATIONS.saturating_add(command.len());
        EVALUATIONS_START.set(budget);
        EVALUATIONS_LEFT.set(budget);
        COMPOUND_ANALYSIS.set(super::super::compound::within_analysis_limit(command));
    }
    match EVALUATIONS_LEFT.get().checked_sub(1) {
        Some(rest) => {
            EVALUATIONS_LEFT.set(rest);
            true
        }
        None => false,
    }
}
