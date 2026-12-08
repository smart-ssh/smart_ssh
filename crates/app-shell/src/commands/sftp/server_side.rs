//! Spec 0054, part 3: recursive delete, chmod and chown on the elevated channel run
//! on the server as one sudo command (see
//! `app_logic::sftp_ops::server_side`). When that is not possible (sudo does
//! not allow the tool, the tool is missing, it fails), the caller continues
//! with the checked SFTP steps; what the command already did stays done.

use super::*;
use crate::commands::elevation::ElevatedAudit;
use crate::elevated_sftp::SudoAuth;
use crate::file_ops::OpHandle;
use app_logic::sftp_ops::server_side::{
    server_side_command, ServerSideOp, EXIT_PATH_CHANGED, EXIT_TOOL_UNKNOWN,
};
use secrecy::zeroize::Zeroizing;
use ssh_manager_core::ssh::{CommandOutput, SshError};

/// Runs `op` on `path` on the server as the elevated user. `true` when the
/// command ran and succeeded.
///
/// With a password channel the stored sudo password is written to the
/// command's stdin for `sudo -S -k` (which always asks); the checks and the
/// tools under it never read stdin. The transport is held only while the
/// exec channel opens (issue #328); once `stop` is stopped, the channel is
/// closed and the caller's checked steps end at their first check.
pub(super) async fn run_on_server(
    session: &Session,
    audit: &ElevatedAudit,
    op: ServerSideOp,
    path: &str,
    stop: &OpHandle,
) -> bool {
    use secrecy::ExposeSecret;
    let password = match audit.sudo_auth {
        SudoAuth::Nopasswd => None,
        SudoAuth::Password => match session.safety.sudo_password.get() {
            Some(password) => Some(password),
            None => return false,
        },
    };
    let Some(command) = server_side_command(op, path, &audit.user, password.is_some()) else {
        return false;
    };
    let stdin = password.map(|password| {
        let mut stdin = Zeroizing::new(password.expose_secret().as_bytes().to_vec());
        stdin.push(b'\n');
        stdin
    });
    let result = execute(session, &command, stdin.as_deref().map(Vec::as_slice), stop).await;
    match result {
        Ok(output) if output.exit_code == Some(0) => true,
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = match output.exit_code {
                Some(EXIT_TOOL_UNKNOWN) => "the server's tool is not one known to walk safely",
                Some(EXIT_PATH_CHANGED) => "the selected entry is gone or not a folder of its own",
                _ => "the command did not succeed",
            };
            tracing::warn!(
                exit_code = ?output.exit_code,
                stderr = %stderr.lines().next().unwrap_or("").chars().take(200).collect::<String>(),
                path,
                "recursive change on the server: {reason}; continuing with checked steps"
            );
            false
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                path,
                "recursive change on the server could not run; continuing with checked steps"
            );
            false
        }
    }
}

/// Runs `command`, holding the transport only until the exec channel is
/// open where the transport can split the start; closes the channel once
/// `stop` is stopped.
async fn execute(
    session: &Session,
    command: &str,
    stdin: Option<&[u8]>,
    stop: &OpHandle,
) -> Result<CommandOutput, SshError> {
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let (sink, _sink_rx) = ssh_manager_core::ssh::exec_output_channel();
    let mut transport = session.transport.lock().await;
    let running = match transport.start_exec(command, stdin).await? {
        Some(running) => {
            drop(transport);
            running.run(cancel_rx, sink)
        }
        None => {
            return match stdin {
                Some(stdin) => transport.execute_with_stdin(command, stdin).await,
                None => transport.execute(command).await,
            }
        }
    };
    tokio::pin!(running);
    let mut tick = tokio::time::interval(crate::file_ops::PROGRESS_MIN_INTERVAL);
    let mut cancel_tx = Some(cancel_tx);
    loop {
        tokio::select! {
            outcome = &mut running => return outcome.map(|o| o.output),
            _ = tick.tick(), if cancel_tx.is_some() => {
                if stop.is_stopped() {
                    if let Some(tx) = cancel_tx.take() {
                        let _ = tx.send(());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests_commands;
