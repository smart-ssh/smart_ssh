//! Audit line of a file-browser change made with elevated rights.

/// Who a change was made as and how sudo authenticated (never the password).
pub(crate) struct ElevatedAudit {
    pub(crate) user: String,
    pub(crate) sudo_auth: crate::elevated_sftp::SudoAuth,
    /// Issue #1192: `sftp-server` logs to the server's auth log.
    pub(super) server_logging: bool,
}

/// Spec 0067, A5 (builds on the audit trail of 0054): every server-changing
/// file browser action in elevated mode leaves a structured log line marked
/// "elevated" with the target user and source "manual". Only the action and
/// paths, never file contents. Also logged on failure (`ok = false`): a
/// recursive delete/chmod can fail midway after entries were already changed.
pub(crate) fn audit_elevated_change(
    elevated_user: Option<&ElevatedAudit>,
    action: &'static str,
    path: &str,
    ok: bool,
) {
    if let Some(audit) = elevated_user {
        let target_user = audit.user.as_str();
        tracing::info!(
            sudo_auth = audit.sudo_auth.as_str(),
            server_logging = audit.server_logging,
            action,
            path,
            ok,
            elevated = true,
            target_user,
            source = "manual",
            "file browser change with elevated rights"
        );
    }
}
