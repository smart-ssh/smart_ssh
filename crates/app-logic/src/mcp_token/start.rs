//! Spec 0028, §8a: starting the MCP server. When the port cannot be bound,
//! the token is renewed at once and the failure is kept for the settings and
//! the activity center.
//!
//! Why renew: MCP clients are configured with the fixed endpoint and the
//! token. If something else holds the port, the clients send their token
//! there. A new token makes that copy worthless. Until a start succeeds the
//! token counts as possibly taken: a token entered in a client meanwhile
//! could have gone to the other program too, so the next start renews it
//! again before the server accepts a connection. The suspicion is kept in
//! the settings ([`SuspectFlag`]), so a restart of the app in between does
//! not start with that token either.

use std::sync::atomic::Ordering;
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
    pub suspect: &'a (dyn SuspectFlag + Sync),
}

/// Spec 0028, §8a: the stored "token possibly taken" flag, so that it
/// outlives a restart of the app.
pub trait SuspectFlag {
    /// The stored flag; `true` when it cannot be read.
    fn load(&self) -> bool;
    fn store(&self, suspect: bool) -> crate::error::CommandResult<()>;
}

/// Starts the server unless one runs. On a bind failure the token is
/// renewed (database and live value), counts as possibly taken, and the
/// failure is stored in `mcp.start_failure` and returned. The suspicion is
/// stored before binding; the server does not start when that fails. A start
/// after a failure renews the token first and does not start when that
/// fails. A successful start clears the failure and the suspicion.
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
    if tokens.suspect.load() {
        mcp.token_suspect.store(true, Ordering::SeqCst);
    }
    // From here on a bind may hand the token to another program, so the
    // suspicion is stored before anything binds (fail closed): when it
    // cannot be stored, nothing binds. The in-memory flag keeps the next
    // start renewing the token until a start succeeds.
    let was_suspect = mcp.token_suspect.swap(true, Ordering::SeqCst);
    if was_suspect && !renew(mcp, tokens) {
        return Err(record(
            mcp,
            McpStartFailure {
                port_in_use: false,
                token_renewed: false,
            },
        ));
    }
    if !store_suspicion(tokens) {
        return Err(record(
            mcp,
            McpStartFailure {
                port_in_use: false,
                token_renewed: was_suspect,
            },
        ));
    }
    match mcp_server::serve(config, backend, mcp.token.clone()).await {
        Ok(handle) => {
            tracing::info!(origin = "mcp", addr = %handle.local_addr, "mcp server started");
            *runtime = Some(handle);
            clear_suspicion(mcp, tokens);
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

/// Stores the suspicion; `false` when that failed (the server must not bind).
fn store_suspicion(tokens: &TokenSource<'_>) -> bool {
    match tokens.suspect.store(true) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(
                origin = "mcp",
                code = err.code.unwrap_or("none"),
                "mcp token suspicion not stored; the server does not start"
            );
            false
        }
    }
}

/// Clears the suspicion after a successful start. A failed clear leaves the
/// flags set: the next start renews the token once more, which is safe.
fn clear_suspicion(mcp: &McpState, tokens: &TokenSource<'_>) {
    match tokens.suspect.store(false) {
        Ok(()) => mcp.token_suspect.store(false, Ordering::SeqCst),
        Err(err) => tracing::warn!(
            origin = "mcp",
            code = err.code.unwrap_or("none"),
            "mcp token suspicion not cleared"
        ),
    }
}

fn record(mcp: &McpState, failure: McpStartFailure) -> McpStartFailure {
    *lock_tolerating_poison(&mcp.start_failure) = Some(failure);
    failure
}

#[cfg(test)]
mod tests;
