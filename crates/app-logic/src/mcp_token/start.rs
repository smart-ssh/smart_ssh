//! Spec 0028, §8a: starting the MCP server. When the port cannot be bound,
//! the token is renewed at once and the failure is kept for the settings and
//! the activity center.
//!
//! Why renew: MCP clients are configured with the fixed endpoint and the
//! token. If something else holds the port, the clients send their token
//! there. A new token makes that copy worthless. A token counts as safe only
//! while a positive marker vouches for it ([`CleanMarker`]): the marker is
//! written after a successful start and removed before every bind. A start
//! whose marker is missing, unreadable or for another token renews the token
//! before the server accepts a connection, so a lost or reset settings file
//! can never make a possibly captured token look clean (fail closed).

use std::sync::atomic::Ordering;
use std::sync::Arc;

use secrecy::ExposeSecret;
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
    pub marker: &'a (dyn CleanMarker + Sync),
}

/// Spec 0028, §8a: the stored proof that the current token was served by a
/// successful start and has not been exposed to a failed one since.
pub trait CleanMarker {
    /// The stored marker; `None` when missing or unreadable.
    fn load(&self) -> Option<String>;
    /// Stores the marker, or removes it for `None`.
    fn store(&self, marker: Option<&str>) -> crate::error::CommandResult<()>;
}

/// The marker for `token`: a domain-separated SHA-256 of it, so the stored
/// value never reveals the token and is bound to exactly this token.
fn marker_for(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"smart-ssh/mcp-token-clean/v1\0");
    hasher.update(token.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Marks `token` as clean: it is served by a running server that holds the
/// port. Also used when the user renews the token while the server runs.
pub fn mark_clean(marker: &dyn CleanMarker, token: &str) -> crate::error::CommandResult<()> {
    marker.store(Some(&marker_for(token)))
}

/// Starts the server unless one runs. A start whose marker does not match
/// the token renews it first and does not start when that fails. The marker
/// is removed before binding (the server does not start when that fails), so
/// a failed bind leaves no marker for a token that may have been captured.
/// On a bind failure the token is renewed (database and live value) and the
/// failure is stored in `mcp.start_failure` and returned. A successful start
/// clears the failure and stores the marker for the token it serves.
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
    let vouched = tokens.marker.load() == Some(marker_for(mcp.token.get().expose_secret()));
    let must_renew = !vouched || mcp.token_suspect.load(Ordering::SeqCst);
    // From here on a bind may hand the token to another program; the
    // in-memory flag keeps the next start in this session renewing it until
    // a start succeeds.
    mcp.token_suspect.store(true, Ordering::SeqCst);
    if must_renew && !renew(mcp, tokens) {
        return Err(record(
            mcp,
            McpStartFailure {
                port_in_use: false,
                token_renewed: false,
            },
        ));
    }
    if !remove_marker(tokens) {
        return Err(record(
            mcp,
            McpStartFailure {
                port_in_use: false,
                token_renewed: must_renew,
            },
        ));
    }
    match mcp_server::serve(config, backend, mcp.token.clone()).await {
        Ok(handle) => {
            tracing::info!(origin = "mcp", addr = %handle.local_addr, "mcp server started");
            *runtime = Some(handle);
            mark_started(mcp, tokens);
            *lock_tolerating_poison(&mcp.start_failure) = None;
            Ok(())
        }
        Err(err) => {
            let port_in_use = err.kind() == std::io::ErrorKind::AddrInUse;
            tracing::warn!(origin = "mcp", port_in_use, error = %err, "mcp server start failed");
            let token_renewed = renew(mcp, tokens);
            Err(record(
                mcp,
                McpStartFailure {
                    port_in_use,
                    token_renewed,
                },
            ))
        }
    }
}

/// Renews the token in the database and the live value.
fn renew(mcp: &McpState, tokens: &TokenSource<'_>) -> bool {
    match regenerate_token(tokens.credentials, tokens.legacy, tokens.generate) {
        Ok(token) => {
            mcp.token.set(token);
            true
        }
        Err(err) => {
            tracing::warn!(
                origin = "mcp",
                code = err.code.unwrap_or("none"),
                "mcp token not renewed"
            );
            false
        }
    }
}

/// Removes the marker; `false` when that failed (the server must not bind).
fn remove_marker(tokens: &TokenSource<'_>) -> bool {
    match tokens.marker.store(None) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(
                origin = "mcp",
                code = err.code.unwrap_or("none"),
                "mcp token marker not removed; the server does not start"
            );
            false
        }
    }
}

/// Stores the marker for the served token after a successful start. A failed
/// write leaves the in-memory flag set and the marker missing: the next start
/// renews the token once more, which is safe.
fn mark_started(mcp: &McpState, tokens: &TokenSource<'_>) {
    match mark_clean(tokens.marker, mcp.token.get().expose_secret()) {
        Ok(()) => mcp.token_suspect.store(false, Ordering::SeqCst),
        Err(err) => tracing::warn!(
            origin = "mcp",
            code = err.code.unwrap_or("none"),
            "mcp token marker not stored"
        ),
    }
}

fn record(mcp: &McpState, failure: McpStartFailure) -> McpStartFailure {
    *lock_tolerating_poison(&mcp.start_failure) = Some(failure);
    failure
}

#[cfg(test)]
mod tests;
