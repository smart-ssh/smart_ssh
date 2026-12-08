//! Spec 0054, part 3: recursive delete, chmod and chown on the elevated channel run
//! on the server as one sudo command (see
//! `app_logic::sftp_ops::server_side`). When that is not possible (sudo does
//! not allow the tool, the tool is missing, it fails), the caller continues
//! with the checked SFTP steps; what the command already did stays done.

use super::*;
use crate::commands::elevation::ElevatedAudit;
use crate::elevated_sftp::SudoAuth;
use app_logic::sftp_ops::server_side::{server_side_command, ServerSideOp};

/// Runs `op` on `path` on the server as the elevated user. `true` when the
/// command ran and succeeded.
///
/// With a password channel the stored sudo password is written to the
/// command's stdin for `sudo -S -k` (which always asks); `rm`, `chmod` and
/// `chown` never read stdin. The command takes one round trip for the whole tree and
/// cannot be stopped from here once it runs.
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
    let result = {
        let mut transport = session.transport.lock().await;
        match &password {
            Some(password) => {
                let mut stdin = password.expose_secret().as_bytes().to_vec();
                stdin.push(b'\n');
                transport.execute_with_stdin(&command, &stdin).await
            }
            None => transport.execute(&command).await,
        }
    };
    match result {
        Ok(output) if output.exit_code == Some(0) => true,
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            tracing::warn!(
                exit_code = ?output.exit_code,
                stderr = %stderr.lines().next().unwrap_or("").chars().take(200).collect::<String>(),
                path,
                "recursive change on the server did not succeed; continuing with checked steps"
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
