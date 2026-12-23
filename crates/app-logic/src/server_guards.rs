//! Checks that refuse a server input before anything is read or written.

use ssh_manager_core::shared::ServerId;

use crate::error::{CommandError, CommandResult};

/// Spec 0032, section 6: the local pseudo-server is excluded as a jump host.
///
/// Spec 0082, A6/A7: the refusal has to happen before anything is read or written in the
/// keychain, so [`crate::servers::update_server`] calls it inside this Tauri-free layer too;
/// `commands::create_server` uses the same check.
pub fn reject_local_jump_host(jump_host: Option<ServerId>) -> CommandResult<()> {
    if jump_host.is_some_and(crate::dto::is_local) {
        return Err(CommandError::with_code(
            "Der lokale Pseudo-Server kann nicht als Jump-Host verwendet werden",
            "SERVER_JUMP_HOST_LOCAL",
        ));
    }
    Ok(())
}
