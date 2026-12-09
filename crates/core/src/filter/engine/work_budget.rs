//! The work budget of one `evaluate()`.

/// How many commands one `evaluate()` may evaluate: [`BASE_EVALUATIONS`] plus
/// one for every [`BYTES_PER_EVALUATION`] bytes of the text (every command,
/// code or substitution read out of the text counts one). Each level of
/// nesting can read the same text more than one way, so without a bound the
/// count grows exponentially with the depth; a command that needs more is
/// denied like one that nests too deeply, never rated by the part that was
/// read.
///
/// The budget bounds the number of evaluations, not the work of each one.
/// That is bounded by the length of the text: only a command up to
/// `compound::ANALYSIS_MAX_BYTES` is read at all (longer text takes the path
/// of text over the length limit), so every evaluation is of a short text.
pub(super) const BASE_EVALUATIONS: usize = 256;
/// One more evaluation for every this many bytes of the text.
pub(super) const BYTES_PER_EVALUATION: usize = 8;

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
        let budget = BASE_EVALUATIONS.saturating_add(command.len() / BYTES_PER_EVALUATION);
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
