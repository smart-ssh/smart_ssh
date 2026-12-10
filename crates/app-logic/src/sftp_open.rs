//! Issue #1666: the one place that opens the normal SFTP channel — at
//! connect, at reconnect and for the lazy open of the AI file actions
//! (`ensure_sftp_open`). Every open is bounded by the time its
//! [`CheckDeadline`] has left (at most `PROBE_TIMEOUT`), so a
//! server that accepts the request and never answers cannot hold a connect
//! or a reconnect.
//!
//! The only command run here is the non-elevated `sftp-server` start at the
//! probed path (security invariant 14: fixed text, no AI/user/server input).

use ssh_manager_core::ssh::{SftpSession, SshError, SshTransport};

use crate::capability_probes::{sftp_server_path, CheckDeadline};

/// Whether a refused SFTP subsystem may fall back to an exec channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fallback {
    /// The subsystem only: the lazy open of AI file actions must not start a
    /// process on the server.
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
