use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use ssh_manager_core::profiles::{
    CredentialError, CredentialRef, CredentialResult, MCP_SERVER_TOKEN_REF,
    MCP_TOKEN_MARKER_KEY_REF,
};
use ssh_manager_core::shared::ServerId;

use super::*;
use crate::error::CommandResult;
use crate::test_support::InMemoryCredentialStore;

struct NoLegacyFile;

impl LegacyMcpTokenFile for NoLegacyFile {
    fn adoption_allowed(&self) -> CommandResult<bool> {
        Ok(false)
    }

    fn read_token(&self) -> CommandResult<Option<String>> {
        Ok(None)
    }

    fn remove_token(&self) -> CommandResult<()> {
        Ok(())
    }
}

/// The stored clean marker (Spec 0028, §8a), in memory.
#[derive(Default)]
struct StoredMarker(std::sync::Mutex<Option<String>>);

impl StoredMarker {
    /// A marker vouching for `token` under the key in `credentials`, as a
    /// successful start leaves it.
    fn vouching_for(credentials: &(dyn CredentialStore + Send + Sync), token: &str) -> Self {
        let marker = Self::default();
        mark_clean(credentials, &marker, token).unwrap();
        marker
    }
    /// Whether the marker vouches for `token` under the key now in
    /// `credentials`.
    fn vouches_for(&self, credentials: &dyn CredentialStore, token: &str) -> bool {
        match (credentials.get(&key_reference()), self.load()) {
            (Ok(key), Some(marker)) => marker_matches(&key, token, &marker),
            _ => false,
        }
    }
}

/// A secret store that already holds a marker key, as after a first start.
fn store_with_key() -> InMemoryCredentialStore {
    let credentials = InMemoryCredentialStore::default();
    credentials
        .set(&key_reference(), SecretString::from("k".repeat(40)))
        .unwrap();
    credentials
}

/// Marker keys that differ per call.
fn counting_keys() -> impl Fn() -> String + Sync {
    let next = std::sync::atomic::AtomicUsize::new(1);
    move || {
        format!(
            "{:0>40}",
            next.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        )
    }
}

impl CleanMarker for StoredMarker {
    fn load(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
    fn store(&self, marker: Option<&str>) -> CommandResult<()> {
        *self.0.lock().unwrap() = marker.map(str::to_string);
        Ok(())
    }
}

struct NoBackend;

#[async_trait::async_trait]
impl mcp_server::McpBackend for NoBackend {
    fn spawn_tool_call(&self, _: ssh_manager_core::ssh::BoxedTask) -> bool {
        false
    }
    async fn list_servers(&self) -> Vec<mcp_server::ServerSummary> {
        Vec::new()
    }
    async fn server_notes(&self, _: ServerId) -> Result<String, mcp_server::LookupError> {
        Err(mcp_server::LookupError::UnknownServer)
    }
    async fn propose_action(
        &self,
        _: ServerId,
        _: ssh_manager_core::profiles::AiAction,
        _: Option<String>,
        _: mcp_server::ApprovalSignal,
    ) -> Result<mcp_server::ActionOutcome, mcp_server::LookupError> {
        Err(mcp_server::LookupError::UnknownServer)
    }
}

fn config(bind_addr: SocketAddr) -> mcp_server::McpServerConfig {
    mcp_server::McpServerConfig {
        bind_addr,
        confirm_timeout: Duration::from_secs(5),
    }
}

fn live_token(mcp: &McpState) -> String {
    mcp.token.get().expose_secret().to_string()
}

/// HTTP status of an MCP `initialize` request sent with `token`.
async fn status_with_token(addr: SocketAddr, token: &'static str) -> u16 {
    tokio::task::spawn_blocking(move || {
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut head = [0u8; 12];
        stream.read_exact(&mut head).unwrap();
        String::from_utf8_lossy(&head[9..12]).parse().unwrap()
    })
    .await
    .unwrap()
}

/// A new token per call: `token-1`, `token-2`, ...
fn counting_generator() -> impl Fn() -> String + Sync {
    let next = std::sync::atomic::AtomicUsize::new(1);
    move || {
        format!(
            "token-{}",
            next.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        )
    }
}

/// A secret store that cannot write the entries in `refuse`; it reads and
/// writes everything else like the in-memory one.
struct RefusingStore {
    inner: InMemoryCredentialStore,
    refuse: &'static [&'static str],
}

impl RefusingStore {
    fn new(refuse: &'static [&'static str]) -> Self {
        Self {
            inner: store_with_key(),
            refuse,
        }
    }
}

impl CredentialStore for RefusingStore {
    fn get(&self, r: &CredentialRef) -> CredentialResult<SecretString> {
        self.inner.get(r)
    }
    fn set(&self, r: &CredentialRef, value: SecretString) -> CredentialResult<()> {
        if self.refuse.contains(&r.as_str()) {
            return Err(CredentialError::Backend("locked".into()));
        }
        self.inner.set(r, value)
    }
    fn delete(&self, r: &CredentialRef) -> CredentialResult<()> {
        self.inner.delete(r)
    }
}

fn mcp_with(token: &str) -> McpState {
    McpState {
        token: mcp_server::SharedToken::new(token),
        ..McpState::default()
    }
}

fn free_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

async fn stop(mcp: &McpState) {
    let handle = mcp.runtime.lock().await.take().unwrap();
    handle.shutdown().await;
}

/// Spec 0028, §8a: a taken port is a failure with a renewed token (database
/// and live value). The next start renews it again before it accepts
/// anything: the server refuses the old token and the one that existed
/// between the failure and the start, and accepts only the newest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_taken_port_renews_the_token_and_the_next_start_renews_it_again() {
    let squatter = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = squatter.local_addr().unwrap();
    let credentials = store_with_key();
    let mcp = mcp_with("old-token");
    let generate = counting_generator();
    let keys = counting_keys();
    // The old token was vouched for: only the failed bind makes it suspect.
    let marker = StoredMarker::vouching_for(&credentials, "old-token");
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        generate_key: &keys,
        marker: &marker,
    };

    let failure = start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap_err();

    let expected = McpStartFailure {
        port_in_use: true,
        token_renewed: true,
        marker_failed: false,
    };
    assert_eq!(failure, expected);
    assert_eq!(*mcp.start_failure.lock().unwrap(), Some(expected));
    assert!(mcp.runtime.lock().await.is_none());
    assert_eq!(live_token(&mcp), "token-1");
    let stored = credentials
        .get(&CredentialRef::new(MCP_SERVER_TOKEN_REF.to_string()))
        .unwrap();
    assert_eq!(stored.expose_secret(), "token-1");
    assert_eq!(marker.load(), None, "no marker vouches for a failed start");

    // A fresh port: rebinding the released one can hit TIME_WAIT on Windows.
    drop(squatter);
    let addr = free_addr();
    start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap();
    assert_eq!(*mcp.start_failure.lock().unwrap(), None);
    assert_eq!(live_token(&mcp), "token-2");
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    assert_eq!(status_with_token(addr, "token-1").await, 401);
    assert_ne!(status_with_token(addr, "token-2").await, 401);
    assert!(marker.vouches_for(&credentials, "token-2"));

    // The success vouches for the token: a restart keeps it.
    stop(&mcp).await;
    start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap();
    assert_eq!(live_token(&mcp), "token-2");
    stop(&mcp).await;
}

/// A secret store that cannot write keeps the old token, and the failure
/// says the token was not renewed. The next start does not run with that
/// token: it tries again, and without a new token the server stays off and
/// the warning stays.
#[tokio::test]
async fn test_without_a_renewed_token_the_server_does_not_start() {
    let squatter = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = squatter.local_addr().unwrap();
    let mcp = mcp_with("old-token");
    let credentials = RefusingStore::new(&[MCP_SERVER_TOKEN_REF]);
    let marker = StoredMarker::vouching_for(&credentials, "old-token");
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &|| "new-token".to_string(),
        generate_key: &counting_keys(),
        marker: &marker,
    };

    let failure = start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap_err();
    assert!(failure.port_in_use);
    assert!(!failure.token_renewed);
    assert_eq!(live_token(&mcp), "old-token");

    drop(squatter);
    let failure = start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap_err();
    let expected = McpStartFailure {
        port_in_use: false,
        token_renewed: false,
        marker_failed: false,
    };
    assert_eq!(failure, expected);
    assert_eq!(*mcp.start_failure.lock().unwrap(), Some(expected));
    assert!(mcp.runtime.lock().await.is_none());
    assert!(
        TcpListener::bind(addr).is_ok(),
        "nothing listens on the port"
    );

    // A restart of the app (fresh state, same stored marker): the port is
    // free, renewal still fails, so the old token is not served.
    assert!(
        !marker.vouches_for(&credentials, "old-token"),
        "the marker was removed before the failed bind"
    );
    let restarted = mcp_with("old-token");
    start_server(
        &restarted,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap_err();
    assert!(restarted.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok(), "still nothing listens");
}

/// Runs one start with an existing token `old-token` and the given stored
/// marker; returns the state and the marker afterwards, the server is stopped.
async fn start_with_marker(
    credentials: &InMemoryCredentialStore,
    marker: StoredMarker,
) -> (McpState, StoredMarker, SocketAddr) {
    let addr = free_addr();
    let generate = counting_generator();
    let keys = counting_keys();
    let mcp = mcp_with("old-token");
    let tokens = TokenSource {
        credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        generate_key: &keys,
        marker: &marker,
    };
    start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap();
    (mcp, marker, addr)
}

/// Spec 0028, §8a, counter-proof: with no marker at all (settings file lost
/// or reset) the existing token is renewed before the server accepts a
/// connection. Serving `old-token` here is the bug this decision closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_missing_marker_renews_the_token_before_binding() {
    let credentials = store_with_key();
    let (mcp, marker, addr) = start_with_marker(&credentials, StoredMarker::default()).await;
    assert_eq!(live_token(&mcp), "token-1");
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    assert_ne!(status_with_token(addr, "token-1").await, 401);
    assert!(
        marker.vouches_for(&credentials, "token-1"),
        "marker updated after start"
    );
    stop(&mcp).await;
}

/// A marker for another token (e.g. a settings file shared with another
/// installation) does not vouch for this one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_marker_for_another_token_renews_the_token() {
    let credentials = store_with_key();
    let other = StoredMarker::vouching_for(&credentials, "other-token");
    let (mcp, marker, addr) = start_with_marker(&credentials, other).await;
    assert_eq!(live_token(&mcp), "token-1");
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    assert!(marker.vouches_for(&credentials, "token-1"));
    assert!(!marker.vouches_for(&credentials, "other-token"));
    stop(&mcp).await;
}

/// A marker for the current token lets the start keep it, and the marker
/// stays for it afterwards. The stored value is not the token itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_matching_marker_keeps_the_token() {
    let credentials = store_with_key();
    let vouching = StoredMarker::vouching_for(&credentials, "old-token");
    let (mcp, marker, addr) = start_with_marker(&credentials, vouching).await;
    assert_eq!(live_token(&mcp), "old-token");
    assert_ne!(status_with_token(addr, "old-token").await, 401);
    assert!(marker.vouches_for(&credentials, "old-token"));
    assert!(!marker.load().unwrap().contains("old-token"));
    stop(&mcp).await;
}

/// A marker that cannot be stored.
struct FailingMarker {
    stored: Option<String>,
    fail_removal: bool,
}

impl CleanMarker for FailingMarker {
    fn load(&self) -> Option<String> {
        self.stored.clone()
    }
    fn store(&self, marker: Option<&str>) -> CommandResult<()> {
        if marker.is_none() && !self.fail_removal {
            return Ok(());
        }
        Err(crate::error::CommandError::with_code(
            "no",
            "SETTINGS_STORE_FAILED",
        ))
    }
}

/// Fail closed: when the marker cannot be removed before the bind, the server
/// does not bind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_the_server_does_not_bind_when_the_marker_cannot_be_removed() {
    let addr = free_addr();
    let credentials = store_with_key();
    let generate = counting_generator();
    let keys = counting_keys();
    let stored = StoredMarker::vouching_for(&credentials, "old-token").load();
    let marker = FailingMarker {
        stored,
        fail_removal: true,
    };
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        generate_key: &keys,
        marker: &marker,
    };
    let mcp = mcp_with("old-token");
    let failure = start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap_err();
    assert!(failure.marker_failed && !failure.port_in_use);
    assert_eq!(*mcp.start_failure.lock().unwrap(), Some(failure));
    assert!(mcp.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok(), "nothing listens");
}

/// When the marker cannot be written after a successful start, the server
/// runs, but the next start renews the token (in memory and, with the marker
/// missing, after a restart as well).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_marker_that_cannot_be_stored_renews_the_token_at_the_next_start() {
    let addr = free_addr();
    let credentials = store_with_key();
    let generate = counting_generator();
    let keys = counting_keys();
    let marker = FailingMarker {
        stored: None,
        fail_removal: false,
    };
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        generate_key: &keys,
        marker: &marker,
    };
    let mcp = mcp_with("old-token");
    start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap();
    assert_eq!(live_token(&mcp), "token-1");
    assert!(
        mcp.runtime.lock().await.is_some(),
        "the server keeps running"
    );
    assert!(mcp.token_suspect.load(std::sync::atomic::Ordering::SeqCst));
    stop(&mcp).await;
    start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap();
    assert_eq!(live_token(&mcp), "token-2");
    stop(&mcp).await;
}

/// Renewal failing with a missing marker: nothing binds and the old token is
/// not served, also after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_missing_marker_with_failing_renewal_does_not_start() {
    let addr = free_addr();
    let marker = StoredMarker::default();
    let credentials = RefusingStore::new(&[MCP_SERVER_TOKEN_REF]);
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &|| "new-token".to_string(),
        generate_key: &counting_keys(),
        marker: &marker,
    };
    for _ in 0..2 {
        let mcp = mcp_with("old-token");
        let failure = start_server(
            &mcp,
            config(addr),
            Arc::new(NoBackend),
            Arc::default(),
            &tokens,
        )
        .await
        .unwrap_err();
        assert!(!failure.token_renewed);
        assert!(mcp.runtime.lock().await.is_none());
        assert!(TcpListener::bind(addr).is_ok(), "nothing listens");
    }
    assert_eq!(marker.load(), None);
}

/// Spec 0028, §8a: a marker made without the key (the unkeyed SHA-256 of the
/// token, or any text) is not accepted, also when the key store holds a key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_marker_made_without_the_key_is_not_accepted() {
    use sha2::{Digest, Sha256};
    let unkeyed: String = Sha256::digest(b"old-token")
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    for forged in [unkeyed, "not hex".to_string(), String::new()] {
        let credentials = store_with_key();
        let marker = StoredMarker::default();
        marker.store(Some(&forged)).unwrap();
        let (mcp, marker, addr) = start_with_marker(&credentials, marker).await;
        assert_eq!(live_token(&mcp), "token-1", "forged marker {forged:?}");
        assert_eq!(status_with_token(addr, "old-token").await, 401);
        assert!(marker.vouches_for(&credentials, "token-1"));
        stop(&mcp).await;
    }
}

/// A marker made without any key in the secret store (first start after the
/// upgrade, or the key entry lost) vouches for nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_marker_without_a_stored_key_is_not_accepted() {
    let with_key = store_with_key();
    let stale = StoredMarker::vouching_for(&with_key, "old-token");
    let credentials = InMemoryCredentialStore::default();
    let (mcp, marker, _addr) = start_with_marker(&credentials, stale).await;
    assert_eq!(live_token(&mcp), "token-1");
    assert!(marker.vouches_for(&credentials, "token-1"));
    stop(&mcp).await;
}

/// Spec 0028, §8a: a marker that was valid before a bind attempt is not
/// accepted after it: the attempt rotated the key. Replaying the old marker
/// (e.g. a restored copy of the settings file) renews the token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_marker_valid_before_a_bind_attempt_is_not_accepted_after_it() {
    let credentials = store_with_key();
    let before = StoredMarker::vouching_for(&credentials, "old-token");
    let replay = before.load().unwrap();
    let (mcp, marker, addr) = start_with_marker(&credentials, before).await;
    assert_eq!(live_token(&mcp), "old-token", "the matching marker is kept");
    stop(&mcp).await;
    assert_ne!(
        marker.load(),
        Some(replay.clone()),
        "the marker is stored under the new key"
    );
    let replayed = StoredMarker::default();
    replayed.store(Some(&replay)).unwrap();
    assert!(
        !replayed.vouches_for(&credentials, "old-token"),
        "the previous marker no longer verifies under the rotated key"
    );

    let generate = counting_generator();
    let keys = counting_keys();
    marker.store(Some(&replay)).unwrap();
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        generate_key: &keys,
        marker: &marker,
    };
    let restarted = mcp_with("old-token");
    start_server(
        &restarted,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap();
    assert_eq!(live_token(&restarted), "token-1");
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    stop(&restarted).await;
}

/// Fail closed: when the key cannot be rotated, nothing binds. The key is
/// unchanged then, so the old marker still vouches for the old token only,
/// which no listener has seen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_the_server_does_not_bind_when_the_key_cannot_be_rotated() {
    let addr = free_addr();
    let credentials = RefusingStore::new(&[MCP_TOKEN_MARKER_KEY_REF]);
    let marker = StoredMarker::vouching_for(&credentials, "old-token");
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &counting_generator(),
        generate_key: &counting_keys(),
        marker: &marker,
    };
    let mcp = mcp_with("old-token");
    let failure = start_server(
        &mcp,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap_err();
    assert!(failure.marker_failed && !failure.port_in_use);
    assert_eq!(*mcp.start_failure.lock().unwrap(), Some(failure));
    assert!(mcp.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok(), "nothing listens");
    assert_eq!(live_token(&mcp), "old-token");
    assert!(
        marker.vouches_for(&credentials, "old-token"),
        "the unchanged key still matches the unchanged marker"
    );
    assert!(
        !marker.vouches_for(&credentials, "token-1"),
        "the old marker vouches for no other token"
    );
}

/// The case the key rotation exists for: the bind fails, the renewal fails,
/// the rotation succeeded, and the old marker is put back (restored settings
/// copy). After a restart nothing binds with the old token; once the secret
/// store works again the token is renewed first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_restored_marker_after_failed_bind_and_renewal_is_not_accepted_after_restart() {
    let squatter = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = squatter.local_addr().unwrap();
    let credentials = RefusingStore::new(&[MCP_SERVER_TOKEN_REF]);
    let marker = StoredMarker::vouching_for(&credentials, "old-token");
    let old_marker = marker.load().unwrap();
    let keys = counting_keys();
    let generate = counting_generator();
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        generate_key: &keys,
        marker: &marker,
    };
    let failure = start_server(
        &mcp_with("old-token"),
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap_err();
    assert!(failure.port_in_use);
    assert!(!failure.token_renewed, "the renewal failed");
    drop(squatter);

    marker.store(Some(&old_marker)).unwrap();
    assert!(
        !marker.vouches_for(&credentials, "old-token"),
        "the key was rotated, so the restored marker is worthless"
    );

    // Restart with the secret store still refusing the token: nothing binds.
    let addr = free_addr();
    let restarted = mcp_with("old-token");
    start_server(
        &restarted,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &tokens,
    )
    .await
    .unwrap_err();
    assert!(restarted.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok(), "nothing listens");

    // Restart with a working secret store: the token is renewed first.
    let working = TokenSource {
        credentials: &credentials.inner,
        ..tokens
    };
    let restarted = mcp_with("old-token");
    start_server(
        &restarted,
        config(addr),
        Arc::new(NoBackend),
        Arc::default(),
        &working,
    )
    .await
    .unwrap();
    assert_ne!(live_token(&restarted), "old-token");
    let renewed: &'static str = Box::leak(live_token(&restarted).into_boxed_str());
    assert_ne!(status_with_token(addr, renewed).await, 401);
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    stop(&restarted).await;
}

/// `decode_hex` is strict: lowercase `[0-9a-f]`, even length; a valid marker
/// still verifies.
#[test]
fn test_decode_hex_is_strict() {
    assert_eq!(decode_hex("00ff7a"), Some(vec![0x00, 0xff, 0x7a]));
    assert_eq!(decode_hex(""), Some(vec![]));
    assert_eq!(decode_hex("+f"), None, "a leading plus");
    assert_eq!(decode_hex("0+"), None);
    assert_eq!(decode_hex("-1"), None);
    assert_eq!(decode_hex("zz"), None);
    assert_eq!(decode_hex("FF"), None, "uppercase is not what we write");
    assert_eq!(decode_hex("abc"), None, "odd length");
    assert_eq!(decode_hex("é1"), None);
    let key = SecretString::from("k".repeat(40));
    assert!(marker_matches(&key, "t", &marker_for(&key, "t")));
    let marker = marker_for(&key, "t");
    assert!(!marker_matches(&key, "t", &format!("+{}", &marker[1..])));
}
