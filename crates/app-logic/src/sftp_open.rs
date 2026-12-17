//! Issue #1666: the one place that opens the normal SFTP channel — at
//! connect, at reconnect, for the lazy open of the AI file actions
//! (`ensure_sftp_open`) and for the per-message retry before the chat tools
//! are built (`Session::retry_sftp_open_for_tools`). Every open is bounded by the time its
//! [`CheckDeadline`] has left (at most `PROBE_TIMEOUT`), so a
//! server that accepts the request and never answers cannot hold a connect
//! or a reconnect.
//!
//! The only command run here is the non-elevated `sftp-server` start at the
//! probed path (security invariant 14: fixed text, no AI/user/server input).

use ssh_manager_core::ssh::{SftpSession, SshError, SshTransport};

use crate::capability_probes::sftp_server_path;
use crate::check_deadline::CheckDeadline;

/// Whether a refused SFTP subsystem may fall back to an exec channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fallback {
    /// The subsystem only: the lazy open of AI file actions and the
    /// per-message retry before the chat tools are built (issue #1846) never
    /// use an exec channel.
    SubsystemOnly,
    /// Then `sftp-server` over an exec channel, at the probed path.
    OverExec,
}

impl Fallback {
    /// The exec fallback needs command execution on the server.
    pub(crate) fn for_exec(exec: bool) -> Self {
        if exec {
            Self::OverExec
        } else {
            Self::SubsystemOnly
        }
    }
}

/// Opens the normal SFTP channel within the time `deadline` has left (at
/// most `PROBE_TIMEOUT`; none left: `SshError::Timeout`). Returns it and
/// whether it runs over an exec channel. If the fallback is not allowed or
/// fails, the subsystem error is returned as it is.
pub(crate) async fn open_sftp(
    transport: &mut dyn SshTransport,
    fallback: Fallback,
    deadline: CheckDeadline,
) -> Result<(Box<dyn SftpSession>, bool), SshError> {
    let Some(limit) = deadline.limit() else {
        return Err(SshError::Timeout);
    };
    tokio::time::timeout(limit, open_unbounded(transport, fallback, deadline))
        .await
        .unwrap_or(Err(SshError::Timeout))
}

async fn open_unbounded(
    transport: &mut dyn SshTransport,
    fallback: Fallback,
    deadline: CheckDeadline,
) -> Result<(Box<dyn SftpSession>, bool), SshError> {
    let subsystem_error = match transport.open_sftp().await {
        Ok(sftp) => return Ok((sftp, false)),
        Err(err) => err,
    };
    if fallback == Fallback::SubsystemOnly {
        return Err(subsystem_error);
    }
    let Some(path) = sftp_server_path(transport, deadline).await else {
        return Err(subsystem_error);
    };
    match transport.open_sftp_via_exec(&path).await {
        Ok(sftp) => Ok((sftp, true)),
        Err(err) => {
            tracing::debug!(error = %err, "sftp over exec failed");
            Err(subsystem_error)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_trait::async_trait;
    use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, PtySize};

    use super::*;

    /// Issue #1833: every request hangs; all checks together stay within the
    /// deadline, and the shell check that was cut short does not say the
    /// shell is unavailable.
    #[tokio::test(start_paused = true)]
    async fn test_nothing_answered_all_checks_end_within_one_deadline() {
        struct Silent;
        #[async_trait]
        impl SshTransport for Silent {
            async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
                std::future::pending().await
            }
            async fn open_shell(
                &mut self,
                _: PtySize,
            ) -> Result<Box<dyn InteractiveShell>, SshError> {
                std::future::pending().await
            }
            async fn open_sftp(
                &mut self,
            ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
                std::future::pending().await
            }
            async fn disconnect(&mut self) -> Result<(), SshError> {
                Ok(())
            }
        }
        let started = tokio::time::Instant::now();
        let deadline = CheckDeadline::start();
        let mut transport = Silent;
        // Another 8 s of time is spent before the checks: they get the rest.
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert!(
            !crate::capability_probes::run_exec_probes(&mut transport, false, deadline)
                .await
                .exec
        );
        let sftp = open_sftp(&mut transport, Fallback::OverExec, deadline).await;
        assert!(matches!(sftp, Err(SshError::Timeout)));
        assert!(crate::capability_probes::shell_possible(&mut transport, deadline).await);
        assert_eq!(started.elapsed(), crate::check_deadline::CHECKS_BUDGET);
        // Used up: nothing is started any more.
        assert!(deadline.limit().is_none());
        let again = open_sftp(&mut transport, Fallback::SubsystemOnly, deadline).await;
        assert!(matches!(again, Err(SshError::Timeout)));
        assert_eq!(started.elapsed(), crate::check_deadline::CHECKS_BUDGET);
    }
}
