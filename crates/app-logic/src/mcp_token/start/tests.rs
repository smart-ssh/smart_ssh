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

/// The stored suspicion flag (Spec 0028, §8a), in memory.
#[derive(Default)]
struct StoredFlag(std::sync::atomic::AtomicBool);

impl SuspectFlag for StoredFlag {
    fn load(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn store(&self, suspect: bool) -> CommandResult<()> {
        self.0.store(suspect, std::sync::atomic::Ordering::SeqCst);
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

/// Spec 0028, §8a: a taken port is a failure with a renewed token (database
/// and live value). The next start renews it again before it accepts
/// anything: the server refuses the old token and the one that existed
/// between the failure and the start, and accepts only the newest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_taken_port_renews_the_token_and_the_next_start_renews_it_again() {
    let squatter = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = squatter.local_addr().unwrap();
    let credentials = InMemoryCredentialStore::default();
    let mcp = McpState {
        token: mcp_server::SharedToken::new("old-token"),
        ..McpState::default()
    };
    let generate = counting_generator();
    let flag = StoredFlag::default();
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        suspect: &flag,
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
    assert!(flag.load(), "the suspicion is stored");

    drop(squatter);
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap();
    assert_eq!(*mcp.start_failure.lock().unwrap(), None);
    assert_eq!(live_token(&mcp), "token-2");
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    assert_eq!(status_with_token(addr, "token-1").await, 401);
    assert_ne!(status_with_token(addr, "token-2").await, 401);
    assert!(!flag.load(), "the stored suspicion ends with the start");

    // The suspicion ends with the successful start: a restart keeps the token.
    let handle = mcp.runtime.lock().await.take().unwrap();
    handle.shutdown().await;
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap();
    assert_eq!(live_token(&mcp), "token-2");
    let handle = mcp.runtime.lock().await.take().unwrap();
    handle.shutdown().await;
}

/// A secret store that cannot write keeps the old token, and the failure
/// says the token was not renewed. The next start does not run with that
/// token: it tries again, and without a new token the server stays off and
/// the warning stays.
#[tokio::test]
async fn test_without_a_renewed_token_the_server_does_not_start() {
    let squatter = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = squatter.local_addr().unwrap();
    let mcp = McpState {
        token: mcp_server::SharedToken::new("old-token"),
        ..McpState::default()
    };
    let flag = StoredFlag::default();
    let tokens = TokenSource {
        credentials: &FailingStore,
        legacy: &NoLegacyFile,
        generate: &|| "new-token".to_string(),
        suspect: &flag,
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

    // A restart of the app (fresh state, same stored flag): the port is free,
    // renewal still fails, so the old token is not served.
    assert!(
        flag.load(),
        "the stored suspicion survives the failed renewal"
    );
    let restarted = McpState {
        token: mcp_server::SharedToken::new("old-token"),
        ..McpState::default()
    };
    start_server(&restarted, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();
    assert!(restarted.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok(), "still nothing listens");
}

/// Spec 0028, §8a: after a restart of the app (a fresh `McpState`) the
/// stored suspicion still holds, so the first start renews the token before
/// the server accepts a connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_stored_suspicion_renews_the_token_after_a_restart() {
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let credentials = InMemoryCredentialStore::default();
    let generate = counting_generator();
    let flag = StoredFlag(std::sync::atomic::AtomicBool::new(true));
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        suspect: &flag,
    };
    let mcp = McpState {
        token: mcp_server::SharedToken::new("old-token"),
        ..McpState::default()
    };

    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap();
    assert_eq!(live_token(&mcp), "token-1");
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    assert!(!flag.load());
    let handle = mcp.runtime.lock().await.take().unwrap();
    handle.shutdown().await;
}

/// A stored flag whose writes fail.
struct FailingFlag(std::sync::atomic::AtomicBool);

impl SuspectFlag for FailingFlag {
    fn load(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn store(&self, _: bool) -> CommandResult<()> {
        Err(crate::error::CommandError::with_code(
            "no",
            "SETTINGS_STORE_FAILED",
        ))
    }
}

/// Spec 0028, §8a (fail closed): when the suspicion cannot be stored, the
/// server does not bind, and the next start (in memory) renews the token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_the_server_does_not_bind_when_the_suspicion_cannot_be_stored() {
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let credentials = InMemoryCredentialStore::default();
    let generate = counting_generator();
    let flag = FailingFlag(Default::default());
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate,
        suspect: &flag,
    };
    let mcp = McpState {
        token: mcp_server::SharedToken::new("old-token"),
        ..McpState::default()
    };
    let failure = start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();
    assert!(!failure.port_in_use);
    assert!(mcp.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok(), "nothing listens");
    assert!(mcp.token_suspect.load(std::sync::atomic::Ordering::SeqCst));
    // The retry renews the token before it would bind (and still does not).
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();
    assert_eq!(live_token(&mcp), "token-1");
    assert!(TcpListener::bind(addr).is_ok());
}

/// A stored flag that stays set after a failed bind survives the restart
/// even when renewing the token fails too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_failed_bind_with_failed_renewal_keeps_the_stored_suspicion() {
    let blocker = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = blocker.local_addr().unwrap();
    let generate = counting_generator();
    let flag = StoredFlag::default();
    let tokens = TokenSource {
        credentials: &FailingStore,
        legacy: &NoLegacyFile,
        generate: &generate,
        suspect: &flag,
    };
    let mcp = McpState {
        token: mcp_server::SharedToken::new("old-token"),
        ..McpState::default()
    };
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();
    assert!(flag.load(), "suspicion stored before the bind");
    drop(blocker);
    // Restart: fresh state; renewal still fails, so nothing binds.
    let restarted = McpState {
        token: mcp_server::SharedToken::new("old-token"),
        ..McpState::default()
    };
    start_server(&restarted, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap_err();
    assert!(restarted.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok());
}
