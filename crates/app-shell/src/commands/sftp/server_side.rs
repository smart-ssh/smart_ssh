//! Spec 0054, part 3: recursive delete, chmod and chown on the elevated channel run
//! on the server as one sudo command (see
//! `app_logic::sftp_ops::server_side`). When that is not possible (sudo does
//! not allow the tool, the tool is missing, it fails), the caller continues
//! with the checked SFTP steps (a probe or root-check exit changed nothing; what a tool that failed
//! partway already did stays done, and the checked steps continue from there);
//! a stop or a revocation closes the command's channel and ends the
//! operation in the app. Closing the channel is only a request to the
//! server: the tool runs without a terminal and is not `exec`'d, so it may
//! run to completion, and what it did stays done.

use super::*;
use crate::commands::elevation::ElevatedAudit;
use crate::elevated_sftp::SudoAuth;
use app_logic::sftp_ops::server_side::{
    server_side_command, ServerSideOp, EXIT_PATH_CHANGED, EXIT_ROOT_NOT_PLAIN, EXIT_TOOLS_NOT_SAFE,
};

/// How often a running server command looks at stop and revocation.
const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// What became of the command on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ServerRun {
    /// It ran and succeeded.
    Done,
    /// It did not do the job (tools not known to be safe, the root is not
    /// what the operation needs, sudo refuses, the command fails): the caller
    /// continues with the checked steps.
    Fallback,
    /// A folder at or above the selected entry is not the one that was
    /// selected (replaced by a link): nothing was changed and the checked
    /// steps would only find the same, so the operation ends with
    /// [`ServerRun::tree_changed_error`].
    TreeChanged,
    /// The operation was stopped or the elevated channel revoked before or
    /// during the run; what the command already did stays done. The caller
    /// ends with [`ServerRun::stop_error`].
    Stopped,
}

impl ServerRun {
    /// The error that ends the operation after [`ServerRun::TreeChanged`]
    /// (`SSH_SFTP_TREE_CHANGED`, like the checked steps).
    pub(super) fn tree_changed_error(path: &str) -> ssh_manager_core::ssh::SshError {
        ssh_manager_core::ssh::SshError::SftpTreeChanged(path.to_string())
    }

    /// The error that ends the operation after [`ServerRun::Stopped`]: the
    /// known message of an inactive elevated mode after a revocation, the
    /// quiet "stopped" otherwise.
    pub(super) fn stop_error(channel: &BrowserChannel) -> CommandError {
        if channel.is_revoked() {
            channel.revoked_error()
        } else {
            stopped_error()
        }
    }
}

/// Runs `op` on `path` on the server as the elevated user.
///
/// With a password channel the stored sudo password is handed to the
/// transport together with sudo's prompt marker (Spec 0018, section 5): it is
/// written only after sudo's own prompt, never to the tool, and a transport
/// that cannot wait for the prompt never gets it (then the checked steps run).
/// The copy the transport makes is its own to clear.
///
/// The transport lock is held only until the exec channel is open
/// (issue #328); the run itself reads the channel without it, so the
/// session's terminal, other file operations and a disconnect are not
/// blocked for the length of a large tree. A transport without split start
/// keeps the lock for the whole command (and cannot end it early).
///
/// Stop and revocation are checked before the command starts and while it
/// runs (the exec channel is cancelled and the operation ends in the app;
/// the tool itself may still run to completion on the server); a command
/// that already succeeded counts as done.
pub(super) async fn run_on_server(
    session: &Session,
    channel: &BrowserChannel,
    audit: &ElevatedAudit,
    op_handle: &OpHandle,
    op: ServerSideOp,
    path: &str,
) -> ServerRun {
    let stop_requested = || op_handle.is_stopped() || channel.is_revoked();
    let password = match audit.sudo_auth {
        SudoAuth::Nopasswd => None,
        SudoAuth::Password => match session.safety.sudo_password.get() {
            Some(password) => Some(password),
            None => return ServerRun::Fallback,
        },
    };
    let Some(command) = server_side_command(op, path, &audit.user, password.is_some()) else {
        return ServerRun::Fallback;
    };
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let (sink, _sink_rx) = ssh_manager_core::ssh::exec_output_channel();
    let result = {
        let mut transport = session.transport.lock().await;
        // After the wait for the transport: a revocation while waiting counts.
        if stop_requested() {
            return ServerRun::Stopped;
        }
        let started = match (&password, &command.prompt) {
            (Some(password), Some(prompt)) => {
                transport
                    .start_exec_with_sudo_password(&command.command, prompt, password)
                    .await
            }
            _ => transport.start_exec(&command.command, None).await,
        };
        match started {
            Ok(Some(running)) => {
                drop(transport);
                run_until_stopped(running, cancel_tx, cancel_rx, sink, stop_requested).await
            }
            // No split start. Without a password the command runs with the
            // lock held; with one, the transport cannot wait for sudo's
            // prompt, so the password is not handed over at all.
            Ok(None) if password.is_none() => {
                transport.execute(&command.command).await.map(|output| {
                    ssh_manager_core::ssh::ExecOutcome {
                        output,
                        cancelled: false,
                    }
                })
            }
            Ok(None) => return ServerRun::Fallback,
            Err(err) => Err(err),
        }
    };
    match result {
        Ok(outcome) if outcome.output.exit_code == Some(0) && !outcome.cancelled => ServerRun::Done,
        Ok(outcome) if outcome.cancelled || stop_requested() => ServerRun::Stopped,
        Ok(outcome) if outcome.output.exit_code == Some(EXIT_PATH_CHANGED) => {
            ServerRun::TreeChanged
        }
        Ok(outcome) => {
            let output = outcome.output;
            let reason = match output.exit_code {
                Some(EXIT_TOOLS_NOT_SAFE) => "tools on the server are not known to be safe",
                Some(EXIT_ROOT_NOT_PLAIN) => "the selected entry is not a plain folder or missing",
                _ => "the command did not succeed",
            };
            let stderr = String::from_utf8_lossy(&output.stderr);
            tracing::warn!(
                exit_code = ?output.exit_code,
                stderr = %stderr.lines().next().unwrap_or("").chars().take(200).collect::<String>(),
                path,
                reason,
                "recursive change on the server not done; continuing with checked steps"
            );
            ServerRun::Fallback
        }
        Err(_) if stop_requested() => ServerRun::Stopped,
        Err(err) => {
            tracing::warn!(
                error = %err,
                path,
                "recursive change on the server could not run; continuing with checked steps"
            );
            ServerRun::Fallback
        }
    }
}

/// Reads the started command to its end; once a stop or a revocation shows,
/// the exec channel is cancelled (the sender must stay alive until then: a
/// dropped sender would cancel the run).
async fn run_until_stopped(
    running: Box<dyn ssh_manager_core::ssh::RunningExec>,
    cancel_tx: tokio::sync::oneshot::Sender<()>,
    cancel_rx: tokio::sync::oneshot::Receiver<()>,
    sink: ssh_manager_core::ssh::ExecOutputSink,
    stop_requested: impl Fn() -> bool,
) -> Result<ssh_manager_core::ssh::ExecOutcome, ssh_manager_core::ssh::SshError> {
    let run = running.run(cancel_rx, sink);
    tokio::pin!(run);
    let mut cancel_tx = Some(cancel_tx);
    let mut poll = tokio::time::interval(STOP_POLL);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            result = &mut run => return result,
            _ = poll.tick(), if cancel_tx.is_some() => {
                if stop_requested() {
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
