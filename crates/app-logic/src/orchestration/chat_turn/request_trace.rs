//! Timing, deadline and log lines of one AI request (issues #694, #2044).

use std::sync::atomic::Ordering;

use crate::session::SessionProvider;

use crate::orchestration::action_exec::ApprovalObserver;

/// Issue #694: no AI request lasts longer than this, however much content
/// keeps arriving. Time spent waiting for a user decision does not count
/// (`RequestTrace::exclude_user_wait`).
pub(crate) const TOTAL_REQUEST_DEADLINE: std::time::Duration = std::time::Duration::from_secs(600);

/// A wait for a user decision at least this long: a provider may drop the
/// stream during it (waits can last days, `PENDING_ACTION_CONFIRM_TIMEOUT`),
/// so a transport error as the first event after an approved wait is not
/// shown as an error card (Issue #2044).
const LONG_USER_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Records that the user (not a rule) approved the proposed action and how
/// long the confirmation wait lasted (nanoseconds).
#[derive(Default)]
pub(super) struct UserApproval {
    approved: std::sync::atomic::AtomicBool,
    waited_nanos: std::sync::atomic::AtomicU64,
}

impl UserApproval {
    /// Whether the user approved after a wait long enough that the provider
    /// may have closed the stream (`LONG_USER_WAIT`). Only the confirmation
    /// wait counts, not the second opinion or the command run.
    pub(super) fn approved_after_long_wait(&self) -> bool {
        self.approved.load(Ordering::SeqCst)
            && self.waited_nanos.load(Ordering::SeqCst) >= LONG_USER_WAIT.as_nanos() as u64
    }
}

impl ApprovalObserver for UserApproval {
    fn action_approved(&self) {
        self.approved.store(true, Ordering::SeqCst);
    }

    fn confirmation_waited(&self, waited: std::time::Duration) {
        self.waited_nanos.store(
            waited.as_nanos().min(u64::MAX as u128) as u64,
            Ordering::SeqCst,
        );
    }
}

/// Issue #694: timing and log lines of one AI request. Logs carry the request
/// id, durations and the outcome only, never prompt or answer text.
pub(super) struct RequestTrace {
    started: tokio::time::Instant,
    pub(super) deadline: tokio::time::Instant,
    first_content_logged: bool,
    /// Set after an approved action whose decision wait was long
    /// (`LONG_USER_WAIT`): a transport error as the very next event is the
    /// provider having closed the idle stream, not a failed request.
    pub(super) stream_may_have_closed: bool,
}

impl RequestTrace {
    pub(super) fn new() -> Self {
        let started = tokio::time::Instant::now();
        Self {
            started,
            deadline: started + TOTAL_REQUEST_DEADLINE,
            first_content_logged: false,
            stream_may_have_closed: false,
        }
    }

    /// The time a user decision took does not count toward the deadline: it
    /// limits how long the AI request itself runs, not how long a person
    /// takes to answer (those waits have their own bound,
    /// `PENDING_ACTION_CONFIRM_TIMEOUT`, 3 days).
    pub(super) fn exclude_user_wait(&mut self, wait_started: tokio::time::Instant) {
        self.deadline += wait_started.elapsed();
    }

    pub(super) fn log_first_content(&mut self, chat: &SessionProvider) {
        if self.first_content_logged {
            return;
        }
        self.first_content_logged = true;
        tracing::info!(
            request_id = ?chat.provider.last_request_id(),
            time_to_first_content_ms = self.started.elapsed().as_millis() as u64,
            "AI request: first content received",
        );
    }

    pub(super) fn log_finished(&self, chat: &SessionProvider, outcome: &'static str) {
        tracing::info!(
            request_id = ?chat.provider.last_request_id(),
            duration_ms = self.started.elapsed().as_millis() as u64,
            outcome,
            "AI request finished",
        );
    }
}
