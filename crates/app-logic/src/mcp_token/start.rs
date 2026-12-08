//! Spec 0028, §8a: starting the MCP server. When the port cannot be bound,
//! the token is renewed at once and the failure is kept for the settings and
//! the activity center.
//!
//! Why renew: MCP clients are configured with the fixed endpoint and the
//! token. If something else holds the port, the clients send their token
//! there. A new token makes that copy worthless for the server started
//! later, and the user learns that the clients need the new value.

use std::sync::Arc;

use ssh_manager_core::profiles::CredentialStore;
use ssh_manager_core::sync::lock_tolerating_poison;

use super::{regenerate_token, LegacyMcpTokenFile};
use crate::state::McpState;
// Lives next to `McpState`, which keeps the last one; `state` must not
// depend on this module (module cycle check).
pub use crate::state::McpStartFailure;

/// Where the token lives and how a new one is made.
pub struct TokenSource<'a> {
    pub credentials: &'a (dyn CredentialStore + Send + Sync),
    pub legacy: &'a (dyn LegacyMcpTokenFile + Sync),
    pub generate: &'a (dyn Fn() -> String + Sync),
}

/// Starts the server unless one runs. On a bind failure the token is
/// renewed (database and live value), the failure is stored in
/// `mcp.start_failure` and returned; a successful start clears it.
pub async fn start_server(
    mcp: &McpState,
    config: mcp_server::McpServerConfig,
    backend: Arc<dyn mcp_server::McpBackend>,
    tokens: &TokenSource<'_>,
) -> Result<(), McpStartFailure> {
    let mut runtime = mcp.runtime.lock().await;
    if runtime.is_some() {
        return Ok(());
    }
    match mcp_server::serve(config, backend, mcp.token.clone()).await {
        Ok(handle) => {
            tracing::info!(origin = "mcp", addr = %handle.local_addr, "mcp server started");
            *runtime = Some(handle);
            *lock_tolerating_poison(&mcp.start_failure) = None;
            Ok(())
        }
        Err(err) => {
            let port_in_use = err.kind() == std::io::ErrorKind::AddrInUse;
            let token_renewed =
                match regenerate_token(tokens.credentials, tokens.legacy, tokens.generate) {
                    Ok(token) => {
                        mcp.token.set(token);
                        true
                    }
                    Err(renew_err) => {
                        tracing::warn!(
                            origin = "mcp",
                            code = renew_err.code.unwrap_or("none"),
                            "mcp token not renewed after a failed start"
                        );
                        false
                    }
                };
            tracing::warn!(origin = "mcp", port_in_use, error = %err, "mcp server start failed");
            let failure = McpStartFailure {
                port_in_use,
                token_renewed,
            };
            *lock_tolerating_poison(&mcp.start_failure) = Some(failure);
            Err(failure)
        }
    }
}

#[cfg(test)]
mod tests;
