//! The claim on a lost session while it reconnects (issue #355).

use ssh_manager_core::ai::OutputRedactor;
use ssh_manager_core::ssh::SshTransport;

use super::Session;
use crate::events::ConnectionStatus;

/// Issue #355: proof that this caller owns the running reconnect of a
/// session. Dropped without [`ReconnectClaim::succeed`], the session goes
/// back to `Disconnected`, so the button stays usable after a failure.
pub struct ReconnectClaim<'a> {
    pub(super) session: &'a Session,
    pub(super) settled: bool,
}

impl ReconnectClaim<'_> {
    /// Installs the new connection and marks the session `Connected`.
    pub async fn succeed(
        mut self,
        transport: Box<dyn SshTransport>,
        redactor: Box<dyn OutputRedactor>,
        redaction_incomplete: bool,
        sudo_password: Option<secrecy::SecretString>,
        file_transfer_only: bool,
    ) {
        self.session
            .replace_connection(
                transport,
                redactor,
                redaction_incomplete,
                sudo_password,
                file_transfer_only,
            )
            .await;
        *ssh_manager_core::sync::lock_tolerating_poison(&self.session.conn.status) =
            ConnectionStatus::Connected;
        self.settled = true;
    }
}

impl Drop for ReconnectClaim<'_> {
    fn drop(&mut self) {
        if !self.settled {
            *ssh_manager_core::sync::lock_tolerating_poison(&self.session.conn.status) =
                ConnectionStatus::Disconnected;
        }
    }
}
