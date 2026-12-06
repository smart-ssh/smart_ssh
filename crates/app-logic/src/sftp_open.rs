//! Issue #1666: the one place that opens the normal SFTP channel — over the
//! subsystem first, over an exec channel if the subsystem is not offered. The
//! connect and a lazy re-open after a reconnect use it, so a reconnected
//! session opens SFTP the same way.
//!
//! Every command here is fixed text that never comes from the AI, a user or
//! the server (security invariant 14); the stderr of a probe is dropped
//! (invariant 13).

use std::time::Duration;

use ssh_manager_core::ssh::elevated::{parse_sftp_server_probe, sftp_server_probe_command};
use ssh_manager_core::ssh::{CommandOutput, SftpSession, SshError, SshTransport};

/// Time limit of each probe; a server that never answers must not hang the
/// connect.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) enum Probe {
    Ran(CommandOutput),
    /// The server refused the exec request, or did not answer in time.
    NoExec,
    /// Another failure: says nothing about whether exec works.
    Failed(SshError),
}

pub(crate) async fn probe(transport: &mut dyn SshTransport, command: &str) -> Probe {
    match tokio::time::timeout(PROBE_TIMEOUT, transport.execute(command)).await {
        Ok(Ok(output)) => Probe::Ran(output),
        Ok(Err(SshError::ExecUnavailable(_))) | Err(_) => Probe::NoExec,
        Ok(Err(err)) => Probe::Failed(err),
    }
}

/// Opens the normal SFTP channel. Returns it and whether it runs over an
/// exec channel. Without `exec` the subsystem error is returned as it is.
///
/// The exec fallback starts `sftp-server` without elevation at the path the
/// elevated probe also finds (`sshd_config`, then the usual places); the
/// path is validated before it is part of a command line.
pub(crate) async fn open_sftp(
    transport: &mut dyn SshTransport,
    exec: bool,
) -> Result<(Box<dyn SftpSession>, bool), SshError> {
    let subsystem_error = match transport.open_sftp().await {
        Ok(sftp) => return Ok((sftp, false)),
        Err(err) => err,
    };
    if !exec {
        return Err(subsystem_error);
    }
    let path = match probe(transport, &sftp_server_probe_command()).await {
        Probe::Ran(output) => parse_sftp_server_probe(&output),
        Probe::NoExec | Probe::Failed(_) => None,
    };
    let Some(path) = path else {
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
