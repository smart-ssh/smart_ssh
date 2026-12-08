//! Spec 0054, part 3: recursive delete, chmod and chown on the elevated channel run
//! on the server as one sudo command (see
//! `app_logic::sftp_ops::server_side`). When that is not possible (sudo does
//! not allow the tool, the tool is missing, it fails), the caller continues
//! with the checked SFTP steps; what the command already did stays done
//! (the probes exit before anything is changed).

use super::*;
use crate::commands::elevation::ElevatedAudit;
use crate::elevated_sftp::SudoAuth;
use app_logic::sftp_ops::server_side::{
    server_side_command, ServerSideOp, EXIT_ROOT_NOT_PLAIN, EXIT_TOOLS_NOT_SAFE,
};

/// Runs `op` on `path` on the server as the elevated user. `true` when the
/// command ran and succeeded; anything else (the tools on the server are not
/// known to be safe, the root is not what the operation needs, sudo refuses,
/// the command fails) is `false` and the caller continues with the checked
/// steps.
///
/// With a password channel the stored sudo password is written to the
/// command's stdin for `sudo -S -k` (which always asks); `rm`, `chmod` and
/// `chown` never read stdin. The copy of the password that is sent is zeroed
/// afterwards. This is the one place that feeds the password.
///
/// The transport lock is held only until the exec channel is open
/// (issue #328); the run itself reads the channel without it, so the
/// session's terminal, other file operations and a disconnect are not
/// blocked for the length of a large tree. A transport without split start
/// keeps the lock for the whole command. The command has no cancel: the row
/// shows that it runs on the server, and a disconnect ends the channel.
pub(super) async fn run_on_server(
    session: &Session,
    audit: &ElevatedAudit,
    op: ServerSideOp,
    path: &str,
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
    let stdin = password.as_ref().map(|password| {
        let mut stdin = zeroize::Zeroizing::new(password.expose_secret().as_bytes().to_vec());
        stdin.push(b'\n');
        stdin
    });
    // The sender must outlive the run: a dropped sender would cancel it.
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let (sink, _sink_rx) = ssh_manager_core::ssh::exec_output_channel();
    let result = {
        let mut transport = session.transport.lock().await;
        match transport
            .start_exec(&command, stdin.as_deref().map(Vec::as_slice))
            .await
        {
            Ok(Some(running)) => {
                drop(transport);
                running.run(cancel_rx, sink).await.map(|o| o.output)
            }
            Ok(None) => match &stdin {
                Some(stdin) => transport.execute_with_stdin(&command, stdin).await,
                None => transport.execute(&command).await,
            },
            Err(err) => Err(err),
        }
    };
    drop(stdin);
    match result {
        Ok(output) if output.exit_code == Some(0) => true,
        Ok(output) => {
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

#[cfg(test)]
mod tests_commands;
