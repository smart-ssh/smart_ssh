//! Issue #1722: a client name sent in the MCP `initialize` handshake never
//! reaches the default log unbounded. The MCP protocol library logs its peer
//! info at `info`; the default filter holds it to `warn`. Its own test
//! binary: the subscriber is process-wide state.
#![expect(clippy::unwrap_used, reason = "integration test")]

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_logic::logging::default_filter;
use async_trait::async_trait;
use mcp_server::{
    ActionOutcome, LookupError, McpBackend, McpServerConfig, ServerSummary, SharedToken,
};
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::shared::ServerId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "t";
const MARKER: &str = "CLIENT-NAME-MARKER-1722";

struct Backend;

#[async_trait]
impl McpBackend for Backend {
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

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
    type Writer = Buf;
    fn make_writer(&'a self) -> Buf {
        self.clone()
    }
}

async fn post(addr: std::net::SocketAddr, session: Option<&str>, body: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let session = session
        .map(|s| format!("mcp-session-id: {s}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\n\
         Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
         {session}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    // The reply may be an event stream that stays open: read what arrives
    // within a short window.
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(Ok(n)) =
        tokio::time::timeout(Duration::from_millis(800), stream.read(&mut chunk)).await
    {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn test_oversized_client_name_stays_out_of_the_default_log() {
    let buf = Buf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(default_filter())
        .with_writer(buf.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();

    let handle = mcp_server::serve(
        McpServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            confirm_timeout: Duration::from_secs(5),
        },
        Arc::new(Backend),
        SharedToken::new(TOKEN),
    )
    .await
    .unwrap();
    let addr = handle.local_addr;

    let name = format!("{MARKER}{}", "x".repeat(100_000));
    let init = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": name, "version": "1"}
        }
    })
    .to_string();
    let reply = post(addr, None, &init).await;
    // The handshake really ran: the server answered with its own info.
    assert!(
        reply.contains("serverInfo"),
        "no initialize result: {reply}"
    );
    let session = reply
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("mcp-session-id: ")
                .map(str::to_string)
        })
        .map(|s| s.trim().to_string());
    let notified = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    post(addr, session.as_deref(), notified).await;

    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        !log.contains(MARKER),
        "the client name reached the default log ({} bytes)",
        log.len()
    );
    assert!(log.len() < 10_000, "log line far larger than expected");

    // The library's warn-level events must stay out as well: an oversized
    // request id, an unknown method name, a protocol-version mismatch.
    let big = "y".repeat(100_000);
    let m2 = "ID-MARKER-1722";
    let m3 = "METHOD-MARKER-1722";
    let m4 = "VERSION-MARKER-1722";
    let bodies = [
        format!(r#"{{"jsonrpc":"2.0","id":"{m2}{big}","method":"ping"}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":7,"method":"{m3}{big}"}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":8,"method":"{m3}{big}","params":{{}}}}"#),
    ];
    for b in &bodies {
        post(addr, session.as_deref(), b).await;
    }
    let init2 = serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "initialize",
        "params": {
            "protocolVersion": format!("{m4}{big}"),
            "capabilities": {},
            "clientInfo": {"name": "c", "version": "1"}
        }
    })
    .to_string();
    post(addr, None, &init2).await;
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    for m in [m2, m3, m4] {
        assert!(!log.contains(m), "{m} reached the default log");
    }
    assert!(log.len() < 10_000, "log far larger than expected");
}
