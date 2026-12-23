//! Startet den lokalen MCP-HTTP-Server (Spec 0028, Abschnitt 8: Streamable
//! HTTP, gebunden an `127.0.0.1`, fester Port).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::tower::StreamableHttpService;
use rmcp::transport::StreamableHttpServerConfig;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::auth::{require_bearer_token, SharedToken};
use crate::backend::McpBackend;
use crate::extension::ExtensionSet;
use crate::tool_server::SmartSshMcpServer;

/// Spec 0028, Abschnitt 8: fester Port `47823`, außerhalb üblicher
/// Kollisionsbereiche. Tests binden mit Port `0` an einen freien Port.
pub const DEFAULT_PORT: u16 = 47823;

/// Spec 0028, Abschnitt 7: "konfigurierbares Timeout (Default 5 Minuten)".
pub const DEFAULT_CONFIRM_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Time a client has to deliver a complete request head (Spec 0028, §8).
/// Body reads and response streams of completed requests are not covered.
pub const DEFAULT_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum number of concurrently open connections (Spec 0028, §8). Well
/// above what the session limit needs (one stream plus short requests per
/// session).
pub const DEFAULT_MAX_CONNECTIONS: usize = 64;

/// Grace period for a graceful shutdown before the server task and all
/// connection tasks are aborted (Spec 0028, §8).
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// At most one `warn` per this interval when the connection limit is hit.
const LIMIT_WARN_INTERVAL: Duration = Duration::from_secs(60);

/// Where the listener binds and how long a tool call waits for the user's
/// confirmation (Spec 0028, §7, §8).
#[derive(Debug, Clone)]
pub struct McpServerConfig {
    pub bind_addr: SocketAddr,
    pub confirm_timeout: Duration,
}

/// Connection-level limits of the listener (Spec 0028, §8). The defaults are
/// the production values; tests inject their own via [`serve_with_limits`].
#[derive(Debug, Clone, Copy)]
pub struct ListenerLimits {
    pub header_read_timeout: Duration,
    pub max_connections: usize,
    pub shutdown_grace: Duration,
}

impl Default for ListenerLimits {
    fn default() -> Self {
        Self {
            header_read_timeout: DEFAULT_HEADER_READ_TIMEOUT,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
        }
    }
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            confirm_timeout: DEFAULT_CONFIRM_TIMEOUT,
        }
    }
}

/// Griff auf einen laufenden Server — hält die tatsächlich gebundene
/// Adresse (relevant für Tests, die mit Port `0` einen freien Port vom OS
/// zuweisen lassen) und erlaubt sauberes Beenden.
pub struct McpServerHandle {
    pub local_addr: SocketAddr,
    shutdown: CancellationToken,
    join_handle: tokio::task::JoinHandle<()>,
    shutdown_grace: Duration,
}

impl McpServerHandle {
    /// Beendet den HTTP-Listener und wartet, bis er tatsächlich
    /// geschlossen ist — höchstens `shutdown_grace` lang graceful, danach
    /// werden Server- und alle Verbindungs-Tasks abgebrochen, sodass der
    /// Port frei ist, wenn die Funktion zurückkehrt. Laufende
    /// `propose_action`-Aufrufe im Hintergrund (Spec 0028, Abschnitt 7) sind
    /// davon unabhängig — sie werden über den `McpBackend`, nicht über
    /// diesen Server-Prozess, zu Ende geführt.
    pub async fn shutdown(self) {
        self.shutdown.cancel();
        let mut join_handle = self.join_handle;
        if tokio::time::timeout(self.shutdown_grace, &mut join_handle)
            .await
            .is_err()
        {
            // Dropping the server future drops its `JoinSet`, which aborts
            // every connection task and closes the listener.
            join_handle.abort();
            let _ = join_handle.await;
        }
    }
}

/// Startet den Server; `token` wird dabei nicht kopiert, sondern nur
/// geklont (`Arc`-basiert), damit ein späteres `token.set(...)` (Spec 0028,
/// "Neu generieren") auch diesen bereits laufenden Server sofort betrifft.
pub async fn serve(
    config: McpServerConfig,
    backend: Arc<dyn McpBackend>,
    token: SharedToken,
) -> std::io::Result<McpServerHandle> {
    serve_with_extensions(config, backend, token, Arc::default()).await
}

/// Like [`serve`], with extension crates' tools and hooks (issue #1632).
pub async fn serve_with_extensions(
    config: McpServerConfig,
    backend: Arc<dyn McpBackend>,
    token: SharedToken,
    extensions: Arc<ExtensionSet>,
) -> std::io::Result<McpServerHandle> {
    serve_listener(
        config,
        ListenerLimits::default(),
        backend,
        token,
        extensions,
    )
    .await
}

/// Like [`serve`], with explicit connection limits.
pub async fn serve_with_limits(
    config: McpServerConfig,
    limits: ListenerLimits,
    backend: Arc<dyn McpBackend>,
    token: SharedToken,
) -> std::io::Result<McpServerHandle> {
    serve_listener(config, limits, backend, token, Arc::default()).await
}

/// Binds the listener. On Windows with `SO_EXCLUSIVEADDRUSE`, as Microsoft
/// requires of every server ("Using SO_REUSEADDR and SO_EXCLUSIVEADDRUSE"):
/// no other socket can then share the port (Spec 0028, §11).
#[cfg(windows)]
async fn bind_listener(addr: std::net::SocketAddr) -> std::io::Result<TcpListener> {
    let socket = if addr.is_ipv4() {
        tokio::net::TcpSocket::new_v4()?
    } else {
        tokio::net::TcpSocket::new_v6()?
    };
    exclusive_address_use(&socket)?;
    socket.bind(addr)?;
    socket.listen(1024)
}

#[cfg(not(windows))]
async fn bind_listener(addr: std::net::SocketAddr) -> std::io::Result<TcpListener> {
    TcpListener::bind(addr).await
}

#[cfg(windows)]
fn exclusive_address_use(socket: &tokio::net::TcpSocket) -> std::io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{setsockopt, SOL_SOCKET, SO_EXCLUSIVEADDRUSE};
    let enable: i32 = 1;
    #[expect(
        unsafe_code,
        reason = "setsockopt(2) on a socket this function borrows"
    )]
    // SAFETY: the socket handle is valid while `socket` is borrowed, and
    // `optval` points to an `i32` that lives for the call, with its size as
    // `optlen`.
    let result = unsafe {
        setsockopt(
            socket.as_raw_socket() as usize,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            std::ptr::from_ref(&enable).cast(),
            std::mem::size_of::<i32>() as i32,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

async fn serve_listener(
    config: McpServerConfig,
    limits: ListenerLimits,
    backend: Arc<dyn McpBackend>,
    token: SharedToken,
    extensions: Arc<ExtensionSet>,
) -> std::io::Result<McpServerHandle> {
    let listener = bind_listener(config.bind_addr).await?;
    let local_addr = listener.local_addr()?;

    let cancellation = CancellationToken::new();
    let confirm_timeout = config.confirm_timeout;

    let mcp_service: StreamableHttpService<SmartSshMcpServer, LocalSessionManager> =
        StreamableHttpService::new(
            move || {
                Ok(SmartSshMcpServer::with_extensions(
                    backend.clone(),
                    confirm_timeout,
                    extensions.clone(),
                ))
            },
            LocalSessionManager::default().into(),
            StreamableHttpServerConfig::default()
                .with_cancellation_token(cancellation.child_token()),
        );

    let router = axum::Router::new().nest_service("/mcp", mcp_service).layer(
        axum::middleware::from_fn_with_state(token, require_bearer_token),
    );

    let join_handle = tokio::spawn(accept_loop(
        listener,
        router,
        cancellation.clone(),
        limits.header_read_timeout,
        limits.max_connections,
    ));

    Ok(McpServerHandle {
        local_addr,
        shutdown: cancellation,
        join_handle,
        shutdown_grace: limits.shutdown_grace,
    })
}

/// Accepts connections until `cancellation` fires, then lets the open ones
/// finish gracefully. Connections above `max_connections` are closed
/// immediately (before anything is known about the peer).
async fn accept_loop(
    listener: TcpListener,
    router: axum::Router,
    cancellation: CancellationToken,
    header_read_timeout: Duration,
    max_connections: usize,
) {
    let slots = Arc::new(Semaphore::new(max_connections));
    let mut connections = JoinSet::new();
    let mut last_limit_warn: Option<tokio::time::Instant> = None;
    loop {
        let stream = tokio::select! {
            _ = cancellation.cancelled() => break,
            // Reap finished connection tasks so the set stays small.
            Some(_) = connections.join_next(), if !connections.is_empty() => continue,
            accepted = listener.accept() => match accepted_stream(accepted).await {
                Some(stream) => stream,
                None => continue,
            },
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            drop(stream);
            warn_limit_reached(&mut last_limit_warn, max_connections);
            continue;
        };
        connections.spawn(serve_connection(
            stream,
            router.clone(),
            cancellation.clone(),
            header_read_timeout,
            permit,
        ));
    }
    drop(listener);
    while connections.join_next().await.is_some() {}
}

/// Serves one connection; `_permit` frees the connection slot when it ends.
async fn serve_connection(
    stream: tokio::net::TcpStream,
    router: axum::Router,
    cancellation: CancellationToken,
    header_read_timeout: Duration,
    _permit: tokio::sync::OwnedSemaphorePermit,
) {
    let conn = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(header_read_timeout)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router));
    tokio::pin!(conn);
    let result = tokio::select! {
        result = conn.as_mut() => result,
        _ = cancellation.cancelled() => {
            conn.as_mut().graceful_shutdown();
            conn.await
        }
    };
    if let Err(error) = result {
        if error.is_timeout() {
            tracing::debug!(origin = "mcp", "mcp connection closed: header read timeout");
        }
    }
}

/// Unwraps an accepted connection; a failed `accept` is logged and paused
/// briefly to avoid a busy loop on persistent errors (e.g. EMFILE).
async fn accepted_stream(
    accepted: std::io::Result<(tokio::net::TcpStream, SocketAddr)>,
) -> Option<tokio::net::TcpStream> {
    match accepted {
        Ok((stream, _)) => Some(stream),
        Err(error) => {
            tracing::debug!(origin = "mcp", %error, "mcp accept failed");
            tokio::time::sleep(Duration::from_millis(50)).await;
            None
        }
    }
}

/// Debug log per refused connection; at most one `warn` per
/// `LIMIT_WARN_INTERVAL`.
fn warn_limit_reached(last_warn: &mut Option<tokio::time::Instant>, max_connections: usize) {
    tracing::debug!(origin = "mcp", "mcp connection closed: connection limit");
    let now = tokio::time::Instant::now();
    if last_warn.is_none_or(|t| now.duration_since(t) >= LIMIT_WARN_INTERVAL) {
        *last_warn = Some(now);
        tracing::warn!(
            origin = "mcp",
            max_connections,
            "mcp connection limit reached"
        );
    }
}

#[cfg(all(test, windows))]
mod windows_bind_tests {
    use windows_sys::Win32::Networking::WinSock::{getsockopt, SOL_SOCKET, SO_EXCLUSIVEADDRUSE};

    /// Spec 0028, §11: the listener socket has `SO_EXCLUSIVEADDRUSE` set
    /// before it binds.
    #[tokio::test]
    async fn test_listener_sets_exclusive_address_use() {
        use std::os::windows::io::AsRawSocket;
        let listener = super::bind_listener("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let mut value: i32 = 0;
        let mut len = std::mem::size_of::<i32>() as i32;
        #[expect(unsafe_code, reason = "getsockopt(2) on the test's own listener")]
        // SAFETY: the handle belongs to `listener`, which outlives the call;
        // `value` and `len` are valid for writes of an `i32`.
        let result = unsafe {
            getsockopt(
                listener.as_raw_socket() as usize,
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                std::ptr::from_mut(&mut value).cast(),
                &mut len,
            )
        };
        assert_eq!(result, 0);
        assert_ne!(value, 0, "SO_EXCLUSIVEADDRUSE is set");
    }
}
