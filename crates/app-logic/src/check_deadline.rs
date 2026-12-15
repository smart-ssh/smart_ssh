//! Issue #1833: the one time budget of the connect-time capability checks.

use std::time::Duration;

use tokio::time::Instant;

/// Time limit of each probe; a server that never answers must not hang the
/// connect.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Time all capability checks of one connect (exec probes, command-shell
/// check, opening the file channel, shell check, including the lazy open of
/// the SFTP session; or the SFTP re-open of a reconnect) may use together; a server that answers none of them ends the
/// connect within it.
pub(crate) const CHECKS_BUDGET: Duration = Duration::from_secs(25);

/// One deadline over the capability checks of a connect: each check gets the
/// time left, at most [`PROBE_TIMEOUT`]. A check that finds nothing left is
/// skipped and counts as not answered.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CheckDeadline(Instant);

impl CheckDeadline {
    pub(crate) fn start() -> Self {
        Self(Instant::now() + CHECKS_BUDGET)
    }

    /// The limit for the next check; `None` once the deadline is used up.
    pub(crate) fn limit(self) -> Option<Duration> {
        let left = self.0.saturating_duration_since(Instant::now());
        (!left.is_zero()).then(|| left.min(PROBE_TIMEOUT))
    }
}
