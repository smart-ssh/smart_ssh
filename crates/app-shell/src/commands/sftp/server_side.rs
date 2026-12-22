//! Spec 0054, part 3: recursive delete, chmod and chown on the elevated channel run
//! on the server as one sudo command (see
//! `app_logic::sftp_ops::server_side`). When that is not possible (sudo does
//! not allow the tool, the tool is missing), the caller continues with the
//! checked SFTP steps, but only when nothing ran: sudo refused (the shell under
//! it never printed its start marker), the probe or the root check exited, or
//! the server refused the exec request. A command that failed after it may
//! have started, or whose start failed in a way that does not rule out that
//! it ran, ends the operation with the tree-changed error: what it did stays
//! done and no weaker path continues from there;
//! a stop or a revocation closes the command's channel and ends the
//! operation in the app. Closing the channel is only a request to the
//! server: the tool runs without a terminal and is not `exec`'d, so it may
//! run to completion, and what it did stays done.

use super::*;
use crate::commands::elevation::ElevatedAudit;
use crate::elevated_sftp::SudoAuth;
use app_logic::sftp_ops::server_side::{
    server_side_command, ServerSideOp, EXIT_MARKER_NOT_PRINTED, EXIT_ROOT_NOT_PLAIN,
    EXIT_TOOLS_NOT_SAFE,
};

/// How often a running server command looks at stop and revocation.
const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// What became of the command on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ServerRun {
    /// It ran and succeeded.
    Done,
    /// Nothing ran (tools not known to be safe, the root is not what the
    /// operation needs, no password to hand over, sudo refused, the server
    /// refused the exec request): the caller continues with the checked steps.
    Fallback,
    /// The command may have started and did not succeed (any other exit,
    /// a lost connection, a start error after the request was sent), or it
    /// found a folder at or above the selected entry replaced by a link
    /// (exit 72, nothing changed, the checked steps would only find the
    /// same). Otherwise part of the tree may be changed. Either way there is
    /// no continuation with the checked steps, and the caller ends with
    /// [`ServerRun::failed_error`], whose text says "partly done" also after
    /// exit 72.
    Failed,
    /// The operation was stopped or the elevated channel revoked before or
    /// during the run; what the command already did stays done. The caller
    /// ends with [`ServerRun::stop_error`].
    Stopped,
}

impl ServerRun {
    /// The error that ends the operation after [`ServerRun::Failed`]: the
    /// translated "partly done" error, code `SSH_SFTP_TREE_CHANGED`.
    pub(super) fn failed_error(path: &str) -> CommandError {
        CommandError::from(SshError::SftpTreeChanged(path.to_string()))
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
            Err(err) => return start_failed(&err, path, stop_requested()),
        }
    };
    match result {
        Ok(outcome) if outcome.output.exit_code == Some(0) && !outcome.cancelled => ServerRun::Done,
        Ok(outcome) if outcome.cancelled || stop_requested() => ServerRun::Stopped,
        Ok(outcome) => classify_failure(&outcome.output, &command.started, path),
        Err(_) if stop_requested() => ServerRun::Stopped,
        Err(err) => {
            tracing::warn!(
                error = %err,
                path,
                "recursive change on the server was lost after it started"
            );
            ServerRun::Failed
        }
    }
}

/// The command could not be started. Only the server's explicit refusal of
/// the exec request (`ExecUnavailable`), or a channel open the server
/// refused (`ExecChannelRefused`), proves that nothing ran. Any other error may come after
/// the request was sent (reply timeout, a closed connection, a failed write
/// behind the accepted request), when the command may have run.
fn start_failed(err: &SshError, path: &str, stop_requested: bool) -> ServerRun {
    if matches!(
        err,
        SshError::ExecUnavailable(_) | SshError::ExecChannelRefused(_)
    ) {
        tracing::warn!(
            path,
            "recursive change on the server was refused; continuing with checked steps"
        );
        return ServerRun::Fallback;
    }
    tracing::warn!(
        error = %err,
        path,
        "recursive change on the server could not be started for certain"
    );
    if stop_requested {
        ServerRun::Stopped
    } else {
        ServerRun::Failed
    }
}

/// No start marker on a complete result (exit status, untruncated output).
/// Not when the shell reported that it could not print the marker: then the
/// missing marker proves nothing.
fn is_sudo_refusal(output: &ssh_manager_core::ssh::CommandOutput, started: &str) -> bool {
    output.exit_code.is_some()
        && output.exit_code != Some(EXIT_MARKER_NOT_PRINTED)
        && !output.truncated
        && !String::from_utf8_lossy(&output.stdout).contains(started)
}

/// Sorts a finished, unsuccessful command. With an exit status and complete
/// output but without the `started` marker on stdout the shell under sudo
/// never ran: sudo refused (not allowed, a
/// password it did not get) and nothing changed. With it, exits 70 and 71
/// come from the probe and the root check before the tool ran; anything else
/// (also exit 72, a folder above the entry replaced by a link, which ends the
/// operation without the checked steps) is not continued. Only a sudo refusal
/// (no marker) and exits 70 and 71 let the checked steps continue. The marker, not the exit code or stderr text, tells sudo's
/// own exit 1 from the tool's. A shell that could not print the marker exits
/// with `EXIT_MARKER_NOT_PRINTED` instead; that is a failure too, since the
/// missing marker then proves nothing.
fn classify_failure(
    output: &ssh_manager_core::ssh::CommandOutput,
    started: &str,
    path: &str,
) -> ServerRun {
    // A missing marker proves a sudo refusal only for a complete result: with
    // no exit status (the session ended) or cut-off output the shell may have
    // run and its marker been lost.
    if is_sudo_refusal(output, started) {
        tracing::warn!(
            exit_code = ?output.exit_code,
            path,
            "recursive change on the server was refused by sudo; continuing with checked steps"
        );
        return ServerRun::Fallback;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let first_line = stderr
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(200)
        .collect::<String>();
    match output.exit_code {
        Some(code @ (EXIT_TOOLS_NOT_SAFE | EXIT_ROOT_NOT_PLAIN)) => {
            tracing::warn!(
                exit_code = code,
                stderr = %first_line,
                path,
                "recursive change on the server not done; continuing with checked steps"
            );
            ServerRun::Fallback
        }
        other => {
            tracing::warn!(
                exit_code = ?other,
                stderr = %first_line,
                path,
                "recursive change on the server failed after it may have started"
            );
            ServerRun::Failed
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
