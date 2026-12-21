//! Listener limits (Spec 0028, §8): header read timeout, connection bound and
//! a bounded shutdown. Test-specific limits are injected via `serve_with_limits`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mcp_server::{
    ActionOutcome, ListenerLimits, LookupError, McpBackend, McpServerConfig, ServerSummary,
    SharedToken,
};
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::shared::ServerId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "limits-token";
/// Short header timeout, only for the tests that wait for it to expire.
const HEADER_TIMEOUT: Duration = Duration::from_millis(400);
/// Header timeout for tests whose requests must succeed: a runner stall
/// between connect and write must not cut them.
const SUCCESS_HEADER_TIMEOUT: Duration = Duration::from_secs(3);
const PARTIAL_HEAD: &[u8] = b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\n";
/// Upper bound for "the peer must have been disconnected by now".
const DEADLINE: Duration = Duration::from_secs(10);

struct NoopBackend;

#[async_trait]
impl McpBackend for NoopBackend {
    fn spawn_tool_call(&self, task: ssh_manager_core::ssh::BoxedTask) -> bool {
        tokio::spawn(task);
        true
    }
    async fn list_servers(&self) -> Vec<ServerSummary> {
        Vec::new()
    }
    async fn server_notes(&self, _: ServerId) -> Result<String, LookupError> {
        Err(LookupError::UnknownServer)
    }
    async fn propose_action(
        &self,
        _: ServerId,
        _: AiAction,
        _: Option<String>,
        _: mcp_server::ApprovalSignal,
    ) -> Result<ActionOutcome, LookupError> {
        Err(LookupError::UnknownServer)
    }
}

async fn start(limits: ListenerLimits) -> (mcp_server::McpServerHandle, SocketAddr) {
    let config = McpServerConfig {
        bind_addr: "127.0.0.1:0".parse().expect("valid address"),
        confirm_timeout: Duration::from_secs(5),
    };
    let handle = mcp_server::serve_with_limits(
        config,
        limits,
        Arc::new(NoopBackend),
        SharedToken::new(TOKEN),
    )
    .await
    .expect("server starts");
    let addr = handle.local_addr;
    (handle, addr)
}

fn limits(max_connections: usize) -> ListenerLimits {
    ListenerLimits {
        header_read_timeout: HEADER_TIMEOUT,
        max_connections,
        shutdown_grace: Duration::from_millis(300),
    }
}

async fn stalled(addr: SocketAddr) -> TcpStream {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream.write_all(PARTIAL_HEAD).await.expect("write head");
    stream
}

/// Waits until the server closes the connection; returns whatever it sent.
async fn read_until_closed(stream: &mut TcpStream) -> Vec<u8> {
    let mut received = Vec::new();
    tokio::time::timeout(DEADLINE, stream.read_to_end(&mut received))
        .await
        .expect("server closes the connection in time")
        .ok();
    received
}

/// A real authenticated MCP `initialize` over a fresh connection.
async fn authenticated_initialize(addr: SocketAddr) -> reqwest::StatusCode {
    reqwest::Client::new()
        .post(format!("http://{addr}/mcp"))
        .bearer_auth(TOKEN)
        .header("Accept", "application/json, text/event-stream")
        .json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                       "clientInfo": {"name": "t", "version": "0"}}
        }))
        .send()
        .await
        .expect("request completes")
        .status()
}

#[tokio::test]
async fn test_partial_request_head_is_disconnected_after_header_timeout() {
    let (handle, addr) = start(limits(8)).await;
    let mut client = stalled(addr).await;
    let received = read_until_closed(&mut client).await;
    assert!(
        !String::from_utf8_lossy(&received).contains("200"),
        "no successful response for an incomplete head"
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn test_connection_over_limit_is_closed_and_slots_free_after_timeout() {
    const N: usize = 3;
    // Header timeout far above the assertions below: only the connection
    // limit can close connection N+1 quickly.
    let (handle, addr) = start(ListenerLimits {
        header_read_timeout: Duration::from_secs(120),
        ..limits(N)
    })
    .await;
    let mut held = Vec::new();
    for _ in 0..N {
        held.push(stalled(addr).await);
    }
    let mut extra = TcpStream::connect(addr).await.expect("connect");
    let started = tokio::time::Instant::now();
    let received = read_until_closed(&mut extra).await;
    assert!(received.is_empty());
    assert!(started.elapsed() < Duration::from_secs(5));
    handle.shutdown().await;

    // Slots are freed once the stalled connections time out. The timeout is
    // long enough for the final request to complete on a loaded runner.
    let (handle, addr) = start(ListenerLimits {
        header_read_timeout: SUCCESS_HEADER_TIMEOUT,
        ..limits(N)
    })
    .await;
    let mut held = Vec::new();
    for _ in 0..N {
        held.push(stalled(addr).await);
    }
    for stream in &mut held {
        read_until_closed(stream).await;
    }
    assert!(authenticated_initialize(addr).await.is_success());
    handle.shutdown().await;
}

#[tokio::test]
async fn test_open_response_stream_survives_header_timeout() {
    let (handle, addr) = start(ListenerLimits {
        header_read_timeout: SUCCESS_HEADER_TIMEOUT,
        ..limits(8)
    })
    .await;
    let http = reqwest::Client::new();
    let init = http
        .post(format!("http://{addr}/mcp"))
        .bearer_auth(TOKEN)
        .header("Accept", "application/json, text/event-stream")
        .json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                       "clientInfo": {"name": "t", "version": "0"}}
        }))
        .send()
        .await
        .expect("initialize");
    let session = init
        .headers()
        .get("mcp-session-id")
        .expect("session id")
        .to_str()
        .expect("ascii")
        .to_owned();
    drop(init);
    let mut stream = http
        .get(format!("http://{addr}/mcp"))
        .bearer_auth(TOKEN)
        .header("Accept", "text/event-stream")
        .header("Mcp-Session-Id", &session)
        .send()
        .await
        .expect("open stream");
    assert!(stream.status().is_success(), "{}", stream.status());
    // The stream connection itself must still be open after the header
    // timeout: a read either yields data or stays pending, never EOF/error.
    let end = tokio::time::Instant::now() + SUCCESS_HEADER_TIMEOUT * 2;
    while tokio::time::Instant::now() < end {
        match tokio::time::timeout(Duration::from_millis(100), stream.chunk()).await {
            Err(_) => {}
            Ok(Ok(Some(_))) => {}
            Ok(other) => panic!("stream was closed: {other:?}"),
        }
    }
    handle.shutdown().await;
}

#[tokio::test]
async fn test_shutdown_is_bounded_with_half_sent_request_and_frees_port() {
    // Header timeout far above the grace period: only the abort can end it.
    let (handle, addr) = start(ListenerLimits {
        header_read_timeout: Duration::from_secs(300),
        ..limits(8)
    })
    .await;
    // Complete head, authenticated, body never finishes: a graceful shutdown
    // would wait for it.
    let mut in_flight = TcpStream::connect(addr).await.expect("connect");
    in_flight
        .write_all(
            format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {TOKEN}\r\n\
                 Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
                 Content-Length: 1000\r\n\r\n{{"
            )
            .as_bytes(),
        )
        .await
        .expect("write request");
    let mut stalled_head = stalled(addr).await;
    // A completed round trip on a further connection: the accept loop has
    // taken the stalled ones by now, so shutdown has to abort them.
    let mut probe = TcpStream::connect(addr).await.expect("connect probe");
    probe
        .write_all(b"GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .expect("write probe");
    let reply = read_until_closed(&mut probe).await;
    assert!(String::from_utf8_lossy(&reply).contains("401"));
    tokio::time::timeout(Duration::from_secs(5), handle.shutdown())
        .await
        .expect("shutdown returns in bounded time");
    // Windows can refuse a re-bind while client sockets are open, so there the
    // sockets (including the probe) are checked and dropped first.
    #[cfg(windows)]
    {
        assert_closed(&mut in_flight, &mut stalled_head).await;
        drop((in_flight, stalled_head, probe));
    }
    // Spec 0028 §8: the port is free when shutdown() returns. Off Windows the
    // first bind comes before anything else, so nothing here gives a
    // late-ending server task time to finish.
    let retries = if cfg!(windows) { 20 } else { 0 };
    let mut attempts = 0;
    loop {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(_) => break,
            Err(_) if attempts < retries => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(err) => panic!("port is free again: {err}"),
        }
    }
    #[cfg(not(windows))]
    {
        assert_closed(&mut in_flight, &mut stalled_head).await;
        drop(probe);
    }
}

/// The abort after the grace period closed both stalled connections (EOF or
/// reset, not a hang); the read deadline only bounds a failure.
async fn assert_closed(in_flight: &mut TcpStream, stalled_head: &mut TcpStream) {
    read_until_closed(in_flight).await;
    read_until_closed(stalled_head).await;
}

/// Sends one complete request with the given extra header on a raw connection
/// and returns everything the server wrote until it closed; panics if the
/// connection stays open past `DEADLINE`.
async fn raw_get(addr: SocketAddr, version: &str, extra: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!("GET /mcp {version}\r\nHost: 127.0.0.1\r\n{extra}\r\n");
    stream.write_all(request.as_bytes()).await.expect("write");
    // Only after the first answer is complete, send a second request: a
    // connection that stayed open would answer it as well.
    let mut received = Vec::new();
    let mut chunk = [0u8; 1024];
    while !received.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = tokio::time::timeout(DEADLINE, stream.read(&mut chunk))
            .await
            .expect("first answer in time")
            .expect("read");
        if n == 0 {
            return received;
        }
        received.extend_from_slice(&chunk[..n]);
    }
    stream.write_all(request.as_bytes()).await.ok();
    received.extend(read_until_closed(&mut stream).await);
    received
}

#[tokio::test]
async fn test_unauthorized_response_closes_the_connection() {
    // The header timeout is far above the read deadline, so EOF can only come
    // from the server closing after the 401.
    let (handle, addr) = start(ListenerLimits {
        header_read_timeout: Duration::from_secs(60),
        ..limits(8)
    })
    .await;
    let wrong = "Authorization: Bearer wrong\r\n";
    // HTTP/1.0 with keep-alive is the class hyper used to keep open.
    let keep_alive = "Connection: keep-alive\r\n";
    for version in ["HTTP/1.1", "HTTP/1.0"] {
        for extra in ["", wrong, keep_alive] {
            let received = raw_get(addr, version, extra).await;
            let text = String::from_utf8_lossy(&received).to_lowercase();
            assert!(
                text.starts_with(&format!("{} 401", version.to_lowercase())),
                "got: {text}"
            );
            assert!(text.contains("connection: close"), "got: {text}");
            assert_eq!(
                text.matches(" 401").count(),
                1,
                "second request answered: {text}"
            );
        }
    }
    handle.shutdown().await;
}
