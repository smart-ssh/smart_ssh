use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use ssh_manager_core::profiles::{
    CredentialError, CredentialRef, CredentialResult, MCP_SERVER_TOKEN_REF,
};
use ssh_manager_core::shared::ServerId;

use super::*;
use crate::error::CommandResult;
use crate::test_support::InMemoryCredentialStore;

struct NoLegacyFile;

impl LegacyMcpTokenFile for NoLegacyFile {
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
    /// A marker vouching for `token`, as a successful start leaves it.
    fn vouching_for(token: &str) -> Self {
        let marker = Self::default();
        mark_clean(&marker, token).unwrap();
        marker
    }
    fn vouches_for(&self, token: &str) -> bool {
        self.load() == Some(marker_for(token))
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

/// A secret store that cannot write.
struct FailingStore;

impl CredentialStore for FailingStore {
    fn get(&self, r: &CredentialRef) -> CredentialResult<SecretString> {
        Err(CredentialError::NotFound(r.clone()))
    }
    fn set(&self, _: &CredentialRef, _: SecretString) -> CredentialResult<()> {
        Err(CredentialError::Backend("locked".into()))
    }
    fn delete(&self, _: &CredentialRef) -> CredentialResult<()> {
        Ok(())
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
    let credentials = InMemoryCredentialStore::default();
    let mcp = mcp_with("old-token");
    let generate = counting_generator();
    // The old token was vouched for: only the failed bind makes it suspect.
    let marker = StoredMarker::vouching_for("old-token");
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        marker: &marker,
    };

    let failure = start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();

    let expected = McpStartFailure {
        port_in_use: true,
        token_renewed: true,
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

    drop(squatter);
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap();
    assert_eq!(*mcp.start_failure.lock().unwrap(), None);
    assert_eq!(live_token(&mcp), "token-2");
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    assert_eq!(status_with_token(addr, "token-1").await, 401);
    assert_ne!(status_with_token(addr, "token-2").await, 401);
    assert!(marker.vouches_for("token-2"));

    // The success vouches for the token: a restart keeps it.
    stop(&mcp).await;
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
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
    let marker = StoredMarker::vouching_for("old-token");
    let tokens = TokenSource {
        credentials: &FailingStore,
        legacy: &NoLegacyFile,
        generate: &|| "new-token".to_string(),
        marker: &marker,
    };

    let failure = start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();
    assert!(failure.port_in_use);
    assert!(!failure.token_renewed);
    assert_eq!(live_token(&mcp), "old-token");

    drop(squatter);
    let failure = start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();
    let expected = McpStartFailure {
        port_in_use: false,
        token_renewed: false,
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
        !marker.vouches_for("old-token"),
        "the marker was removed before the failed bind"
    );
    let restarted = mcp_with("old-token");
    start_server(&restarted, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();
    assert!(restarted.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok(), "still nothing listens");
}

/// Runs one start with an existing token `old-token` and the given stored
/// marker; returns the state and the marker afterwards, the server is stopped.
async fn start_with_marker(marker: StoredMarker) -> (McpState, StoredMarker, SocketAddr) {
    let addr = free_addr();
    let credentials = InMemoryCredentialStore::default();
    let generate = counting_generator();
    let mcp = mcp_with("old-token");
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        marker: &marker,
    };
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap();
    (mcp, marker, addr)
}

/// Spec 0028, §8a, counter-proof: with no marker at all (settings file lost
/// or reset) the existing token is renewed before the server accepts a
/// connection. Serving `old-token` here is the bug this decision closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_missing_marker_renews_the_token_before_binding() {
    let (mcp, marker, addr) = start_with_marker(StoredMarker::default()).await;
    assert_eq!(live_token(&mcp), "token-1");
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    assert_ne!(status_with_token(addr, "token-1").await, 401);
    assert!(marker.vouches_for("token-1"), "marker updated after start");
    stop(&mcp).await;
}

/// A marker for another token (e.g. a settings file shared with another
/// installation) does not vouch for this one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_marker_for_another_token_renews_the_token() {
    let (mcp, marker, addr) = start_with_marker(StoredMarker::vouching_for("other-token")).await;
    assert_eq!(live_token(&mcp), "token-1");
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    assert!(marker.vouches_for("token-1"));
    assert!(!marker.vouches_for("other-token"));
    stop(&mcp).await;
}

/// A marker for the current token lets the start keep it, and the marker
/// stays for it afterwards. The stored value is not the token itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_matching_marker_keeps_the_token() {
    let (mcp, marker, addr) = start_with_marker(StoredMarker::vouching_for("old-token")).await;
    assert_eq!(live_token(&mcp), "old-token");
    assert_ne!(status_with_token(addr, "old-token").await, 401);
    assert!(marker.vouches_for("old-token"));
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
    let credentials = InMemoryCredentialStore::default();
    let generate = counting_generator();
    let marker = FailingMarker {
        stored: Some(marker_for("old-token")),
        fail_removal: true,
    };
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        marker: &marker,
    };
    let mcp = mcp_with("old-token");
    let failure = start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();
    assert!(!failure.port_in_use);
    assert!(mcp.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok(), "nothing listens");
}

/// When the marker cannot be written after a successful start, the server
/// runs, but the next start renews the token (in memory and, with the marker
/// missing, after a restart as well).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_marker_that_cannot_be_stored_renews_the_token_at_the_next_start() {
    let addr = free_addr();
    let credentials = InMemoryCredentialStore::default();
    let generate = counting_generator();
    let marker = FailingMarker {
        stored: None,
        fail_removal: false,
    };
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        marker: &marker,
    };
    let mcp = mcp_with("old-token");
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap();
    assert_eq!(live_token(&mcp), "token-1");
    stop(&mcp).await;
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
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
    let tokens = TokenSource {
        credentials: &FailingStore,
        legacy: &NoLegacyFile,
        generate: &|| "new-token".to_string(),
        marker: &marker,
    };
    for _ in 0..2 {
        let mcp = mcp_with("old-token");
        let failure = start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
            .await
            .unwrap_err();
        assert!(!failure.token_renewed);
        assert!(mcp.runtime.lock().await.is_none());
        assert!(TcpListener::bind(addr).is_ok(), "nothing listens");
    }
    assert_eq!(marker.load(), None);
}
