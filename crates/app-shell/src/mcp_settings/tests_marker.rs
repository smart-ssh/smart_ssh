//! Spec 0028, §8a: the start of the MCP server through the real settings
//! store, with an existing token in the secret store, a settings write as
//! `set_mcp_server_enabled` does it, and a restart (a fresh app that reads
//! the file from disk).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use app_logic::mcp_token::start::{is_vouched, start_server};
use app_logic::state::McpState;
use app_logic::test_support::InMemoryCredentialStore;
use secrecy::{ExposeSecret, SecretString};
use ssh_manager_core::profiles::{
    CredentialRef, CredentialStore, MCP_SERVER_TOKEN_REF, MCP_TOKEN_MARKER_KEY_REF,
};
use ssh_manager_core::shared::ServerId;

use super::*;
use crate::first_run_notice::test_support::{lock_async, test_app};

const OLD_TOKEN: &str = "old-token";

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

struct NoLegacyFile;

impl app_logic::mcp_token::LegacyMcpTokenFile for NoLegacyFile {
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

fn free_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

/// The state of an installation after a normal run: the token and the marker
/// key in the secret store.
fn credentials_with_token() -> InMemoryCredentialStore {
    let credentials = InMemoryCredentialStore::default();
    credentials
        .set(
            &CredentialRef::new(MCP_SERVER_TOKEN_REF.to_string()),
            SecretString::from(OLD_TOKEN.to_string()),
        )
        .unwrap();
    credentials
        .set(
            &CredentialRef::new(MCP_TOKEN_MARKER_KEY_REF.to_string()),
            SecretString::from("k".repeat(40)),
        )
        .unwrap();
    credentials
}

/// Restores the shared `settings.json` when the test ends, also on a panic.
struct FileGuard {
    path: std::path::PathBuf,
    content: Option<Vec<u8>>,
}

impl FileGuard {
    fn new(path: std::path::PathBuf) -> Self {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let content = std::fs::read(&path).ok();
        Self { path, content }
    }
}

impl Drop for FileGuard {
    fn drop(&mut self) {
        match &self.content {
            Some(bytes) => std::fs::write(&self.path, bytes).unwrap(),
            None => {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

fn generate_new_token() -> String {
    "new-token".to_string()
}

/// One run of the enable path against `file` (`None` = no file) as it exists
/// when the app starts: the settings write of `set_mcp_server_enabled`, then
/// `start_server` with the real marker. `vouched` first stores a marker for
/// the existing token, as a previous successful start leaves it. Returns the
/// start result, the state, the credentials and the address.
async fn enable_after_restart(
    file: Option<&[u8]>,
    vouched: bool,
    credentials: &InMemoryCredentialStore,
) -> (
    Result<(), McpStartFailure>,
    McpState,
    SocketAddr,
    FileGuard,
    tauri::App<tauri::test::MockRuntime>,
) {
    let seeding = test_app();
    let path = settings_store::settings_store_path(seeding.handle()).unwrap();
    let guard = FileGuard::new(path.clone());
    if vouched {
        std::fs::write(&path, b"{}").unwrap();
        let seeding = test_app();
        app_logic::mcp_token::start::mark_clean(
            credentials,
            &SettingsCleanMarker {
                app: seeding.handle(),
            },
            OLD_TOKEN,
        )
        .unwrap();
    }
    match file {
        Some(bytes) if !vouched => std::fs::write(&path, bytes).unwrap(),
        Some(_) => {}
        None => {
            let _ = std::fs::remove_file(&path);
        }
    }
    drop(seeding);
    // The restart: a fresh app reads the file from disk.
    let app = test_app();
    let handle = app.handle();
    settings_store::update(handle, |changes| {
        changes.set(ENABLED_KEY, serde_json::json!(true));
    })
    .expect("the settings write succeeds");

    let addr = free_addr();
    let mcp = McpState {
        token: mcp_server::SharedToken::new(OLD_TOKEN),
        ..McpState::default()
    };
    let tokens = TokenSource {
        credentials,
        legacy: &NoLegacyFile,
        generate: &generate_new_token,
        generate_key: &generate_marker_key,
        marker: &SettingsCleanMarker { app: handle },
    };
    let config = mcp_server::McpServerConfig {
        bind_addr: addr,
        confirm_timeout: Duration::from_secs(5),
    };
    let result = start_server(&mcp, config, Arc::new(NoBackend), Arc::default(), &tokens).await;
    (result, mcp, addr, guard, app)
}

fn served_token(mcp: &McpState) -> String {
    mcp.token.get().expose_secret().to_string()
}

fn stored_token(credentials: &InMemoryCredentialStore) -> String {
    credentials
        .get(&CredentialRef::new(MCP_SERVER_TOKEN_REF.to_string()))
        .unwrap()
        .expose_secret()
        .to_string()
}

async fn stop(mcp: &McpState) {
    mcp.runtime.lock().await.take().unwrap().shutdown().await;
}

/// A lost, reset, empty or whitespace-only settings file leaves no marker, so
/// the existing token is renewed before the server accepts a connection: the
/// old token gets 401, and the marker on disk vouches for the served token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_lost_settings_file_renews_the_existing_token_before_serving() {
    let _guard = lock_async().await;
    let cases: [(&str, Option<&[u8]>); 4] = [
        ("missing", None),
        ("{}", Some(b"{}")),
        ("empty", Some(b"")),
        ("whitespace", Some(b" \n\t ")),
    ];
    for (name, file) in cases {
        let credentials = credentials_with_token();
        let (result, mcp, addr, _file, app) = enable_after_restart(file, false, &credentials).await;
        result.unwrap_or_else(|failure| panic!("{name}: {failure:?}"));
        assert_eq!(served_token(&mcp), "new-token", "{name}");
        assert_eq!(stored_token(&credentials), "new-token", "{name}");
        assert_eq!(status_with_token(addr, OLD_TOKEN).await, 401, "{name}");
        assert_ne!(status_with_token(addr, "new-token").await, 401, "{name}");
        // A fresh read of the file: the marker is on disk and vouches for the
        // served token only.
        let path = settings_store::settings_store_path(app.handle()).unwrap();
        let on_disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(on_disk[TOKEN_CLEAN_KEY].is_string(), "{name}");
        let marker = SettingsCleanMarker { app: app.handle() };
        assert!(is_vouched(&credentials, &marker, "new-token"), "{name}");
        assert!(!is_vouched(&credentials, &marker, OLD_TOKEN), "{name}");
        stop(&mcp).await;
    }
}

/// A marker that a successful start left for the existing token lets the next
/// start keep it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_matching_marker_on_disk_keeps_the_token() {
    let _guard = lock_async().await;
    let credentials = credentials_with_token();
    let (result, mcp, addr, _file, app) =
        enable_after_restart(Some(b"{}"), true, &credentials).await;
    result.unwrap();
    assert_eq!(served_token(&mcp), OLD_TOKEN);
    assert_eq!(stored_token(&credentials), OLD_TOKEN);
    assert_ne!(status_with_token(addr, OLD_TOKEN).await, 401);
    let marker = SettingsCleanMarker { app: app.handle() };
    assert!(
        is_vouched(&credentials, &marker, OLD_TOKEN),
        "the marker is stored again under the rotated key"
    );
    stop(&mcp).await;
}

/// A corrupt settings file refuses every write, so the marker cannot be
/// removed and nothing binds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_corrupt_settings_file_does_not_bind() {
    let _guard = lock_async().await;
    let credentials = credentials_with_token();
    let seeding = test_app();
    let path = settings_store::settings_store_path(seeding.handle()).unwrap();
    let _file = FileGuard::new(path.clone());
    std::fs::write(&path, b"{ not json").unwrap();
    drop(seeding);
    let app = test_app();
    // The settings write of the enable path refuses the corrupt file.
    assert!(settings_store::update(app.handle(), |changes| {
        changes.set(ENABLED_KEY, serde_json::json!(true));
    })
    .is_err());

    let addr = free_addr();
    let mcp = McpState {
        token: mcp_server::SharedToken::new(OLD_TOKEN),
        ..McpState::default()
    };
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate_new_token,
        generate_key: &generate_marker_key,
        marker: &SettingsCleanMarker { app: app.handle() },
    };
    let config = mcp_server::McpServerConfig {
        bind_addr: addr,
        confirm_timeout: Duration::from_secs(5),
    };
    start_server(&mcp, config, Arc::new(NoBackend), Arc::default(), &tokens)
        .await
        .unwrap_err();
    assert!(mcp.runtime.lock().await.is_none());
    assert!(TcpListener::bind(addr).is_ok(), "nothing listens");
}

/// A marker store that accepts the removal but refuses the write after a
/// successful start; `store_works` switches the write on.
struct RefusingMarker {
    store_works: bool,
    value: std::sync::Mutex<Option<String>>,
}

impl CleanMarker for RefusingMarker {
    fn load(&self) -> Option<String> {
        self.value.lock().unwrap().clone()
    }
    fn store(&self, marker: Option<&str>) -> CommandResult<()> {
        if marker.is_some() && !self.store_works {
            return Err(app_logic::error::CommandError::with_code(
                "no",
                "SETTINGS_STORE_FAILED",
            ));
        }
        *self.value.lock().unwrap() = marker.map(str::to_string);
        Ok(())
    }
}

/// The "marker not stored" notice of the settings follows the real start: set
/// while the server runs without a stored marker, hidden after the stop, and
/// gone after a start that stores it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_the_marker_notice_follows_a_start_that_could_not_store_it() {
    let credentials = credentials_with_token();
    let mcp = McpState {
        token: mcp_server::SharedToken::new(OLD_TOKEN),
        ..McpState::default()
    };
    let marker = RefusingMarker {
        store_works: false,
        value: std::sync::Mutex::new(None),
    };
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate_new_token,
        generate_key: &generate_marker_key,
        marker: &marker,
    };
    let config = || mcp_server::McpServerConfig {
        bind_addr: free_addr(),
        confirm_timeout: Duration::from_secs(5),
    };
    let running = |mcp: &McpState| mcp.runtime.try_lock().map(|r| r.is_some()).unwrap();

    assert!(!marker_not_stored(running(&mcp), &mcp), "before any start");
    start_server(&mcp, config(), Arc::new(NoBackend), Arc::default(), &tokens)
        .await
        .unwrap();
    assert!(
        marker_not_stored(running(&mcp), &mcp),
        "shown while running"
    );
    stop(&mcp).await;
    assert!(
        !marker_not_stored(running(&mcp), &mcp),
        "hidden once stopped"
    );

    let marker = RefusingMarker {
        store_works: true,
        value: std::sync::Mutex::new(None),
    };
    let tokens = TokenSource {
        marker: &marker,
        ..tokens
    };
    start_server(&mcp, config(), Arc::new(NoBackend), Arc::default(), &tokens)
        .await
        .unwrap();
    assert!(
        !marker_not_stored(running(&mcp), &mcp),
        "cleared by a good start"
    );
    stop(&mcp).await;
}

/// The settings the user receives (`build_dto_from`) carry the notice: shown
/// while the server runs without a stored marker, hidden after the stop, and
/// gone after a later start that stores the marker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_the_settings_dto_shows_the_marker_notice_only_while_it_applies() {
    let _guard = lock_async().await;
    let credentials = credentials_with_token();
    let app = test_app();
    let mcp = McpState {
        token: mcp_server::SharedToken::new(OLD_TOKEN),
        ..McpState::default()
    };
    let config = || mcp_server::McpServerConfig {
        bind_addr: free_addr(),
        confirm_timeout: Duration::from_secs(5),
    };
    let dto = || build_dto_from(app.handle(), &mcp, &credentials);

    let failing = RefusingMarker {
        store_works: false,
        value: std::sync::Mutex::new(None),
    };
    let tokens = TokenSource {
        credentials: &credentials,
        legacy: &NoLegacyFile,
        generate: &generate_new_token,
        generate_key: &generate_marker_key,
        marker: &failing,
    };
    start_server(&mcp, config(), Arc::new(NoBackend), Arc::default(), &tokens)
        .await
        .unwrap();
    let shown = dto().await.unwrap();
    assert!(
        shown.running && shown.marker_not_stored,
        "shown while running"
    );
    stop(&mcp).await;
    let stopped = dto().await.unwrap();
    assert!(
        !stopped.running && !stopped.marker_not_stored,
        "hidden once stopped"
    );

    let working = RefusingMarker {
        store_works: true,
        value: std::sync::Mutex::new(None),
    };
    let tokens = TokenSource {
        marker: &working,
        ..tokens
    };
    start_server(&mcp, config(), Arc::new(NoBackend), Arc::default(), &tokens)
        .await
        .unwrap();
    let good = dto().await.unwrap();
    assert!(
        good.running && !good.marker_not_stored,
        "cleared by a good start"
    );
    stop(&mcp).await;
}

/// Renewing the token while the server runs stores a marker that vouches for
/// the new token; with no server running no marker is stored for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_regenerating_the_token_while_the_server_runs_marks_the_new_token_clean() {
    let _guard = lock_async().await;
    let credentials = credentials_with_token();
    let (result, mcp, addr, _file, app) =
        enable_after_restart(Some(b"{}"), true, &credentials).await;
    result.unwrap();
    let marker = SettingsCleanMarker { app: app.handle() };
    assert!(is_vouched(&credentials, &marker, OLD_TOKEN));

    publish_renewed_token(&mcp, &credentials, &marker, "renewed-token".to_string()).await;
    assert_eq!(served_token(&mcp), "renewed-token");
    assert!(
        is_vouched(&credentials, &marker, "renewed-token"),
        "the stored marker vouches for the new token"
    );
    assert!(!is_vouched(&credentials, &marker, OLD_TOKEN));
    assert_eq!(status_with_token(addr, OLD_TOKEN).await, 401);
    stop(&mcp).await;

    // Without a running server the new token is not marked clean.
    publish_renewed_token(&mcp, &credentials, &marker, "later-token".to_string()).await;
    assert_eq!(served_token(&mcp), "later-token");
    assert!(!is_vouched(&credentials, &marker, "later-token"));
}

/// A settings sync that runs while a start renews the token waits for it and
/// then reads the renewed token; it never puts the old one back as the live
/// token. A sync with no start running still updates the live token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_sync_during_a_renewing_start_does_not_restore_the_old_token() {
    let _guard = lock_async().await;
    let seeding = test_app();
    let path = settings_store::settings_store_path(seeding.handle()).unwrap();
    let _file = FileGuard::new(path);
    drop(seeding);
    let app = test_app();
    let credentials = credentials_with_token();
    let mcp = McpState {
        token: mcp_server::SharedToken::new("stale-live-token"),
        ..McpState::default()
    };
    assert_ne!(served_token(&mcp), OLD_TOKEN);

    // A sync with no start running replaces the live token with the stored one.
    sync_live_token_from(app.handle(), &mcp, &credentials, false)
        .await
        .unwrap();
    assert_eq!(served_token(&mcp), OLD_TOKEN);

    // A start holds the runtime lock while it renews.
    let start = mcp.runtime.lock().await;
    let mut sync = Box::pin(sync_live_token_from(
        app.handle(),
        &mcp,
        &credentials,
        false,
    ));
    for _ in 0..3 {
        assert!(
            futures::poll!(sync.as_mut()).is_pending(),
            "the sync must wait for the start"
        );
        tokio::task::yield_now().await;
    }
    credentials
        .set(
            &CredentialRef::new(MCP_SERVER_TOKEN_REF.to_string()),
            SecretString::from("new-token".to_string()),
        )
        .unwrap();
    mcp.token.set("new-token".to_string());
    drop(start);

    sync.await.unwrap();
    assert_eq!(served_token(&mcp), "new-token");
    assert_eq!(stored_token(&credentials), "new-token");
}

/// After a renewing start, a sync keeps the served token, which is the stored
/// one and the one the marker vouches for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_a_sync_after_a_renewing_start_keeps_the_vouched_token() {
    let _guard = lock_async().await;
    let credentials = credentials_with_token();
    let (result, mcp, _addr, _file, app) = enable_after_restart(None, false, &credentials).await;
    result.unwrap();
    sync_live_token_from(app.handle(), &mcp, &credentials, false)
        .await
        .unwrap();
    assert_eq!(served_token(&mcp), "new-token");
    assert_eq!(stored_token(&credentials), "new-token");
    let marker = SettingsCleanMarker { app: app.handle() };
    assert!(is_vouched(&credentials, &marker, &served_token(&mcp)));
    stop(&mcp).await;
}
