//! Spec 0028, §8a: starting the MCP server. When the port cannot be bound,
//! the token is renewed at once and the failure is kept for the settings and
//! the activity center.
//!
//! Why renew: MCP clients are configured with the fixed endpoint and the
//! token. If something else holds the port, the clients send their token
//! there. A new token makes that copy worthless. A token counts as safe only
//! while a positive marker vouches for it ([`CleanMarker`]): an HMAC of the
//! token under a random key that lives only in the secret store. Before every
//! bind the key is rotated and the marker removed; after a successful start
//! the marker is stored under the new key. A start whose marker is missing,
//! unreadable, forged, made under an earlier key or for another token renews
//! the token before the server accepts a connection, and a start that cannot
//! rotate the key does not bind at all (fail closed).

use std::sync::atomic::Ordering;
use std::sync::Arc;

use hmac::{Hmac, KeyInit, Mac};
use secrecy::{ExposeSecret, SecretString};
use sha2::Sha256;
use ssh_manager_core::profiles::{
    CredentialError, CredentialRef, CredentialStore, MCP_TOKEN_MARKER_KEY_REF,
};
use ssh_manager_core::sync::lock_tolerating_poison;

use super::{regenerate_token, LegacyMcpTokenFile};
use crate::error::{secret_store_error, CommandResult};
use crate::state::McpState;
// Lives next to `McpState`, which keeps the last one; `state` must not
// depend on this module (module cycle check).
pub use crate::state::McpStartFailure;

/// Where the token lives and how a new one is made.
pub struct TokenSource<'a> {
    pub credentials: &'a (dyn CredentialStore + Send + Sync),
    pub legacy: &'a (dyn LegacyMcpTokenFile + Sync),
    pub generate: &'a (dyn Fn() -> String + Sync),
    /// Makes the random key of the clean marker; at least 128 bits.
    pub generate_key: &'a (dyn Fn() -> String + Sync),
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

fn key_reference() -> CredentialRef {
    CredentialRef::new(MCP_TOKEN_MARKER_KEY_REF.to_string())
}

fn marker_mac(key: &SecretString, token: &str) -> Hmac<Sha256> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key.expose_secret().as_bytes())
        .expect("HMAC accepts keys of any length");
    mac.update(b"smart-ssh/mcp-token-clean/v2\0");
    mac.update(token.as_bytes());
    mac
}

/// The marker for `token` under `key`: lowercase hex of the HMAC-SHA256.
fn marker_for(key: &SecretString, token: &str) -> String {
    marker_mac(key, token)
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Whether `marker` is the HMAC of `token` under `key`; the comparison runs
/// in constant time.
fn marker_matches(key: &SecretString, token: &str, marker: &str) -> bool {
    let Some(bytes) = decode_hex(marker) else {
        return false;
    };
    marker_mac(key, token).verify_slice(&bytes).is_ok()
}

/// Strict lowercase hex (`[0-9a-f]`, even length), the form `marker_for` writes.
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    fn nibble(digit: u8) -> Option<u8> {
        match digit {
            b'0'..=b'9' => Some(digit - b'0'),
            b'a'..=b'f' => Some(digit - b'a' + 10),
            _ => None,
        }
    }
    let digits = text.as_bytes();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Some(nibble(pair[0])? << 4 | nibble(pair[1])?))
        .collect()
}

/// Whether the stored marker vouches for `token`. No key, no marker or an
/// unreadable key store means no.
pub fn is_vouched(
    credentials: &(dyn CredentialStore + Send + Sync),
    marker: &dyn CleanMarker,
    token: &str,
) -> bool {
    let Ok(key) = credentials.get(&key_reference()) else {
        return false;
    };
    marker
        .load()
        .is_some_and(|marker| marker_matches(&key, token, &marker))
}

/// Marks `token` as clean under the current key: it is served by a running
/// server that holds the port. Also used when the user renews the token while
/// the server runs. Fails when the key cannot be read.
pub fn mark_clean(
    credentials: &(dyn CredentialStore + Send + Sync),
    marker: &dyn CleanMarker,
    token: &str,
) -> CommandResult<()> {
    let key = credentials
        .get(&key_reference())
        .map_err(secret_store_error)?;
    marker.store(Some(&marker_for(&key, token)))
}

/// Replaces the marker key with a new random one, which makes every marker
/// made so far worthless.
fn rotate_key(tokens: &TokenSource<'_>) -> CommandResult<()> {
    let key = (tokens.generate_key)();
    if key.len() < 32 {
        return Err(secret_store_error(CredentialError::Backend(
            "the marker key is too short".to_string(),
        )));
    }
    tokens
        .credentials
        .set(&key_reference(), SecretString::from(key))
        .map_err(secret_store_error)
}

/// Starts the server unless one runs. A start whose marker does not vouch for
/// the token renews it first and does not start when that fails. The marker
/// key is rotated and the marker removed before binding (the server does not
/// start when either fails), so a failed bind leaves no marker that could
/// vouch for a token that may have been captured. A start also renews while
/// the in-memory suspicion of this session is set, even if the marker
/// matches. On a bind failure the token is renewed (database and live value)
/// and the failure is stored in `mcp.start_failure` and returned. A
/// successful start clears the failure and stores the marker for the token it
/// serves; when that write fails the server keeps running and
/// `mcp.token_suspect` stays set.
pub async fn start_server(
    mcp: &McpState,
    config: mcp_server::McpServerConfig,
    backend: Arc<dyn mcp_server::McpBackend>,
    extensions: Arc<mcp_server::ExtensionSet>,
    tokens: &TokenSource<'_>,
) -> Result<(), McpStartFailure> {
    let mut runtime = mcp.runtime.lock().await;
    if runtime.is_some() {
        return Ok(());
    }
    let vouched = is_vouched(
        tokens.credentials,
        tokens.marker,
        mcp.token.get().expose_secret(),
    );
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
                marker_failed: false,
            },
        ));
    }
    if !invalidate_marker(tokens) {
        return Err(record(
            mcp,
            McpStartFailure {
                port_in_use: false,
                token_renewed: false,
                marker_failed: true,
            },
        ));
    }
    match mcp_server::serve_with_extensions(config, backend, mcp.token.clone(), extensions).await {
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
                    marker_failed: false,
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

/// Rotates the marker key and removes the marker; `false` when either failed
/// (the server must not bind).
fn invalidate_marker(tokens: &TokenSource<'_>) -> bool {
    let result = rotate_key(tokens).and_then(|()| tokens.marker.store(None));
    match result {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(
                origin = "mcp",
                code = err.code.unwrap_or("none"),
                "mcp token marker not invalidated; the server does not start"
            );
            false
        }
    }
}

/// Stores the marker for the served token after a successful start. A failed
/// write leaves the in-memory flag set and the marker missing: the next start
/// renews the token once more, which is safe.
fn mark_started(mcp: &McpState, tokens: &TokenSource<'_>) {
    match mark_clean(
        tokens.credentials,
        tokens.marker,
        mcp.token.get().expose_secret(),
    ) {
        Ok(()) => mcp.token_suspect.store(false, Ordering::SeqCst),
        // `token_suspect` stays set; while the server runs the settings show
        // it as the "marker not stored" notice (`build_dto`).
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
