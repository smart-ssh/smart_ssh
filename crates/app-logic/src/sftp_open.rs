//! Issue #1666: opens the normal SFTP channel of the connect and of the
//! reconnect — over the subsystem first, over an exec channel if the
//! subsystem is not offered. The lazy open of the AI file actions
//! (`ensure_sftp_open`) uses the subsystem only and never this.
//!
//! The only command run here is the non-elevated `sftp-server` start at the
//! probed path (security invariant 14: fixed text, no AI/user/server input).

use ssh_manager_core::ssh::{SftpSession, SshError, SshTransport};

use crate::capability_probes::sftp_server_path;

/// Opens the normal SFTP channel. Returns it and whether it runs over an
/// exec channel. Without `exec` the subsystem error is returned as it is.
///
/// The exec fallback starts `sftp-server` without elevation at the path
/// [`sftp_server_path`] finds.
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
    let Some(path) = sftp_server_path(transport).await else {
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
