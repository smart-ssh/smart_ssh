use ssh_manager_core::profiles::AiAction;

use crate::session::Session;
use crate::system_prompt::RequiredCapability;

/// Issue #1667: the capability `action` needs and this server lacks, or
/// `None`. Command execution is read from the session; a file action first
/// tries to open the SFTP channel once more (subsystem only, bounded) because
/// the capability is also cleared by a failed open, which a later reconnect
/// can undo.
pub(super) async fn missing_capability(
    session: &Session,
    action: &AiAction,
) -> Option<RequiredCapability> {
    let mut capabilities = session.capabilities();
    if !capabilities.sftp
        && RequiredCapability::of_tool(action.kind()) == Some(RequiredCapability::Sftp)
        && super::super::remote_files::ensure_sftp_open(session)
            .await
            .is_ok()
    {
        capabilities = session.capabilities();
        capabilities.sftp = true;
    }
    crate::system_prompt::missing_capability(action, capabilities)
}
