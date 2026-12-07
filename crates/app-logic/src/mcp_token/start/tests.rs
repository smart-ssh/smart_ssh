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

/// Spec 0028, §8a: a taken port is a failure with a renewed token (database
/// and live value), and the server started later refuses the old token and
/// accepts the new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_taken_port_renews_the_token_and_the_old_one_is_refused_later() {
    let squatter = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = squatter.local_addr().unwrap();
    let credentials = InMemoryCredentialStore::default();
    let mcp = McpState {
        token: mcp_server::SharedToken::new("old-token"),
        ..McpState::default()
    };
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &|| "new-token".to_string(),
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
    assert_eq!(live_token(&mcp), "new-token");
    let stored = credentials
        .get(&CredentialRef::new(MCP_SERVER_TOKEN_REF.to_string()))
        .unwrap();
    assert_eq!(stored.expose_secret(), "new-token");

    drop(squatter);
    start_server(&mcp, config(addr), Arc::new(NoBackend), &tokens)
        .await
        .unwrap();
    assert_eq!(*mcp.start_failure.lock().unwrap(), None);
    assert_eq!(status_with_token(addr, "old-token").await, 401);
    assert_ne!(status_with_token(addr, "new-token").await, 401);

    let handle = mcp.runtime.lock().await.take().unwrap();
    handle.shutdown().await;
}

/// A secret store that cannot write keeps the old token, and the failure
/// says the token was not renewed.
#[tokio::test]
async fn test_a_failed_renewal_is_reported() {
    struct FailingStore;
    impl CredentialStore for FailingStore {
        fn get(&self, r: &CredentialRef) -> CredentialResult<SecretString> {
            Err(CredentialError::NotFound(r.as_str().to_string()))
        }
        fn set(&self, _: &CredentialRef, _: SecretString) -> CredentialResult<()> {
            Err(CredentialError::Backend("locked".into()))
        }
        fn delete(&self, _: &CredentialRef) -> CredentialResult<()> {
            Ok(())
        }
    }
    let squatter = TcpListener::bind("127.0.0.1:0").unwrap();
    let mcp = McpState {
        token: mcp_server::SharedToken::new("old-token"),
        ..McpState::default()
    };
    let tokens = TokenSource {
        credentials: &FailingStore,
        legacy: &NoLegacyFile,
        generate: &|| "new-token".to_string(),
    };

    let failure = start_server(
        &mcp,
        config(squatter.local_addr().unwrap()),
        Arc::new(NoBackend),
        &tokens,
    )
    .await
    .unwrap_err();

    assert!(failure.port_in_use);
    assert!(!failure.token_renewed);
    assert_eq!(live_token(&mcp), "old-token");
}
