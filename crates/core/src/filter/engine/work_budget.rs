//! The work budget of one `evaluate()`.

/// How many commands one `evaluate()` may evaluate: [`BASE_EVALUATIONS`] plus
/// [`EVALUATIONS_PER_BYTE`] for every byte of the text (every command, code or
/// substitution read out of the text counts one). Each level of nesting can
/// read the same text more than one way, so without a bound the work grows
/// exponentially with the depth; a command that needs more is denied like
/// one that nests too deeply, never rated by the part that was read.
pub(super) const BASE_EVALUATIONS: usize = 1024;
pub(super) const EVALUATIONS_PER_BYTE: usize = 1;

thread_local! {
    /// Evaluations left for the `evaluate()` running on this thread (the
    /// evaluation is synchronous from the top-level call to the result, so
    /// one counter per thread is one per `evaluate()`).
    static EVALUATIONS_LEFT: std::cell::Cell<usize> = const { std::cell::Cell::new(BASE_EVALUATIONS) };
    /// The budget the running `evaluate()` started with.
    static EVALUATIONS_START: std::cell::Cell<usize> = const { std::cell::Cell::new(BASE_EVALUATIONS) };
}

/// Evaluations the running `evaluate()` has used so far (for tests that
/// bound the work by a count instead of by time).
#[cfg(test)]
pub(super) fn evaluations_used() -> usize {
    EVALUATIONS_START.get() - EVALUATIONS_LEFT.get()
}

/// Counts one evaluation of `command`; `false` once the budget of the running
/// `evaluate()` is used up. A top-level call (`depth == 0`) starts a new
/// budget, sized by the text.
pub(super) fn take_evaluation(command: &str, depth: usize) -> bool {
    if depth == 0 {
        let budget =
            BASE_EVALUATIONS.saturating_add(EVALUATIONS_PER_BYTE.saturating_mul(command.len()));
        EVALUATIONS_START.set(budget);
        EVALUATIONS_LEFT.set(budget);
    }
    match EVALUATIONS_LEFT.get().checked_sub(1) {
        Some(rest) => {
            EVALUATIONS_LEFT.set(rest);
            true
        }
        None => false,
    }
}
