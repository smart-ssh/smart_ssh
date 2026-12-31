//! Einstellungen und Lebenszyklus des lokalen MCP-Servers (Spec 0028,
//! Abschnitt 9). Persistiert in der verschlüsselten Datenbank
//! (`crate::security_settings`, Spec 0101, A12.1) — **nicht** direkt
//! vom Frontend geschrieben: Aktivieren/Token-Rotation/Allow-Liste haben
//! eine sofortige Live-Wirkung (laufenden Server starten/stoppen, Token im
//! laufenden Server austauschen, s. Spec Abschnitt 9: "invalidiert das
//! alte Token sofort"), die nur über einen Tauri-Command konsistent mit dem
//! persistierten Wert bleibt — ein reiner JS-seitiger Store-Schreibzugriff
//! hätte keine Wirkung auf einen bereits laufenden Server.

use app_logic::error::ResultCodeExt;
use ssh_manager_core::sync::lock_tolerating_poison;
use std::collections::HashSet;
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime, State};
use tauri_plugin_store::StoreExt;

use ssh_manager_core::shared::ServerId;

use app_logic::mcp_token::start::{CleanMarker, McpStartFailure, TokenSource};

use crate::mcp_backend::AppMcpBackend;
use crate::settings_store;
use app_logic::error::CommandResult;
use app_logic::security_settings::MCP_ALLOWED_SERVERS_KEY;
use app_logic::state::{AppState, McpState};
use ssh_manager_core::profiles::CredentialStore;

const ENABLED_KEY: &str = "mcpServerEnabled";
const TOKEN_KEY: &str = "mcpServerToken";
/// Spec 0028, §8a: hash of the token a successful start served; absent while
/// the token is not vouched for.
const TOKEN_CLEAN_KEY: &str = "mcpServerTokenClean";
/// Spec 0028, Abschnitt 7: "konfigurierbares Timeout (Default 5 Minuten)";
/// ohne gespeicherten Wert gilt `mcp_server::DEFAULT_CONFIRM_TIMEOUT`.
const CONFIRM_TIMEOUT_SECS_KEY: &str = "mcpServerConfirmTimeoutSecs";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerSettingsDto {
    /// The stored switch (Spec 0028, §8a: stays on after a failed start).
    pub enabled: bool,
    /// Whether the server runs; the settings show the token only then.
    pub running: bool,
    /// `http://127.0.0.1:<port>` — der Wert, den der Nutzer in seinen
    /// externen Client (z. B. Claude Codes MCP-Konfiguration) einträgt.
    pub endpoint: String,
    pub token: String,
    pub allowed_server_ids: Vec<String>,
    /// Spec 0028, Abschnitt 7. Wirkt erst auf den **nächsten** Serverstart
    /// (wie der Port auch, s. `McpServerConfig`) — ein bereits laufender
    /// Server wird beim Ändern deshalb neu gestartet (s.
    /// `set_mcp_server_confirm_timeout_secs`), analog zu einem geänderten
    /// Port.
    pub confirm_timeout_secs: u64,
    /// Spec 0028, §8a: why the last start failed (port taken, token
    /// not renewed, marker not updatable); `None` while the server runs or MCP is off.
    pub start_error: Option<McpStartFailure>,
    /// Spec 0028, §8a: the server runs, but its clean marker could not be
    /// stored; the next start renews the token once.
    pub marker_not_stored: bool,
}

/// The token is shown to the user on purpose (IPC), but `Debug` must not
/// print it (issue #848).
impl std::fmt::Debug for McpServerSettingsDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerSettingsDto")
            .field("enabled", &self.enabled)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .field("allowed_server_ids", &self.allowed_server_ids)
            .field("confirm_timeout_secs", &self.confirm_timeout_secs)
            .field("running", &self.running)
            .field("start_error", &self.start_error)
            .field("marker_not_stored", &self.marker_not_stored)
            .finish()
    }
}

fn generate_token() -> String {
    // `.simple()`: keine Bindestriche — etwas kürzer zum Abtippen/Einfügen
    // in eine externe Client-Konfiguration, ohne an kryptographischer
    // Stärke zu verlieren (UUID v4 bleibt 122 Bit Zufall, nur die
    // Textdarstellung ändert sich).
    uuid::Uuid::new_v4().simple().to_string()
}

/// Random key of the clean marker (Spec 0028, §8a): two v4 UUIDs, 244 bits.
fn generate_marker_key() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// Spec 0101, A12: `settings.json` als **alter** Ablageort des Tokens.
///
/// Nur noch Lesen und Entfernen — geschrieben wird dorthin nicht mehr. Die
/// Reihenfolge des Umzugs (schreiben, zurücklesen, vergleichen, dann
/// entfernen) steckt in `app_logic::mcp_token`, damit T12 ohne Fenster
/// läuft; hier bleibt nur der Zugriff auf die Datei, der ohne Tauri nicht
/// geht.
struct SettingsJsonToken<'a, R: Runtime = tauri::Wry> {
    app: &'a AppHandle<R>,
}

impl<R: Runtime> app_logic::mcp_token::LegacyMcpTokenFile for SettingsJsonToken<'_, R> {
    fn adoption_allowed(&self) -> CommandResult<bool> {
        // An unreadable state is an error, never "allowed" (Spec 0101, A12.1).
        let state = crate::security_settings::store(self.app)?
            .migration_state_blocking()
            .or_code("SETTINGS_STORE_FAILED")?;
        Ok(!state.mcp_token_done)
    }

    fn read_token(&self) -> CommandResult<Option<String>> {
        let store = self
            .app
            .store(crate::settings_store::settings_store_file())
            .or_code("SETTINGS_STORE_FAILED")?;
        Ok(store
            .get(TOKEN_KEY)
            .and_then(|v| v.as_str().map(str::to_string)))
    }

    fn remove_token(&self) -> CommandResult<()> {
        // `settings_store::update` puts the key back in memory when the save
        // fails: without that the token would stay in
        // plaintext in the file while every later `read_token` returned
        // `None`, and the plaintext copy A12 removes would survive silently.
        settings_store::update(self.app, |changes| changes.delete(TOKEN_KEY))
    }
}

/// Spec 0028, §8a: the clean marker in the settings store. A missing,
/// unreadable or reset file has no marker, so the next start renews the token.
struct SettingsCleanMarker<'a, R: Runtime = tauri::Wry> {
    app: &'a AppHandle<R>,
}

impl<R: Runtime> CleanMarker for SettingsCleanMarker<'_, R> {
    fn load(&self) -> Option<String> {
        let store = self
            .app
            .store(crate::settings_store::settings_store_file())
            .ok()?;
        store
            .get(TOKEN_CLEAN_KEY)
            .and_then(|v| v.as_str().map(str::to_string))
    }

    fn store(&self, marker: Option<&str>) -> CommandResult<()> {
        settings_store::update(self.app, |changes| match marker {
            Some(marker) => changes.set(TOKEN_CLEAN_KEY, serde_json::json!(marker)),
            None => changes.delete(TOKEN_CLEAN_KEY),
        })
    }
}

/// Liefert das persistierte Token, generiert bei Bedarf eins — so gibt es
/// immer einen Wert zum Anzeigen, sobald der Einstellungen-Screen einmal
/// geöffnet wurde, unabhängig davon, ob MCP bereits aktiviert wurde
/// (Spec 0028, Abschnitt 9: Token wird immer angezeigt).
///
/// Seit Spec 0101 A12 liegt das Token in der verschlüsselten Datenbank; ein
/// Token aus `settings.json` wird beim ersten Aufruf nur übernommen, wenn der
/// Nutzer in diesem Start die Umwandlung einer Klartext-Datenbank bestätigt
/// hat (Issue #1718), sonst entsteht ein neues.
///
/// Works on any runtime and credential store (the tests use a mock app and
/// an in-memory store).
fn load_or_init_token_from<R: Runtime>(
    app: &AppHandle<R>,
    credentials: &(dyn CredentialStore + Send + Sync),
    conversion_confirmed: bool,
) -> CommandResult<String> {
    // **Die Härtung hängt an diesem Weg:** Dieser Weg schreibt das Token
    // nicht in die Datei; ohne diesen Aufruf bliebe `settings.json` bei den
    // Umask-Rechten stehen, mit denen ein anderes Modul sie angelegt hat.
    settings_store::harden_settings_store_permissions(app);
    let token = app_logic::mcp_token::load_or_init_token(
        credentials,
        &SettingsJsonToken { app },
        conversion_confirmed,
        &generate_token,
    )?;
    mark_token_moved(app)?;
    Ok(token)
}

/// From here on a token in `settings.json` is never adopted again: the
/// database holds the token (Spec 0101, A12.1).
fn mark_token_moved<R: Runtime>(app: &AppHandle<R>) -> CommandResult<()> {
    crate::security_settings::store(app)?
        .mark_mcp_token_done_blocking()
        .or_code("SETTINGS_STORE_FAILED")
}

fn load_allowed_servers<R: Runtime>(app: &AppHandle<R>) -> CommandResult<HashSet<ServerId>> {
    let Some(value) = crate::security_settings::get(app, MCP_ALLOWED_SERVERS_KEY)? else {
        return Ok(HashSet::new());
    };
    let Some(array) = value.as_array() else {
        return Ok(HashSet::new());
    };
    Ok(array
        .iter()
        .filter_map(|v| v.as_str())
        .filter_map(|s| uuid::Uuid::parse_str(s).ok())
        .map(ServerId)
        .collect())
}

async fn store_allowed_servers(app: &AppHandle, ids: &HashSet<ServerId>) -> CommandResult<()> {
    let ids_json: Vec<String> = ids.iter().map(|id| id.0.to_string()).collect();
    crate::security_settings::set_all(
        app,
        &[(MCP_ALLOWED_SERVERS_KEY, serde_json::json!(ids_json))],
    )
    .await
}

/// Drops a deleted server from the live allow list; the stored list was
/// already cleaned by `app_logic::security_settings::forget_allowed_server`.
pub(crate) fn forget_allowed_server_live(state: &AppState, id: ServerId) {
    lock_tolerating_poison(&state.mcp.allowed_servers).remove(&id);
}

/// Makes the live allow list follow a committed server change (delete, import,
/// change set, restore): it is reloaded from the stored list, which those
/// paths have narrowed (the delete before it removes the row, import and
/// change set in their transaction). A list that cannot be read is
/// cleared, never kept: nothing is exposed on a stale decision.
pub(crate) fn refresh_live_allowed_servers<R: Runtime>(app: &AppHandle<R>, mcp: &McpState) {
    if let Err(err) = reload_allowed_servers(app, mcp) {
        lock_tolerating_poison(&mcp.allowed_servers).clear();
        tracing::warn!(error = %err.message, "could not reload the MCP allow list; cleared it");
    }
}

/// Registers [`refresh_live_allowed_servers`] for every committed change of
/// the servers.
pub(crate) fn follow_server_changes(app: &AppHandle) {
    let handle = app.clone();
    app.state::<AppState>()
        .data_changes
        .subscribe(Arc::new(move |kinds| {
            if kinds.contains(&ssh_manager_core::data_change::DataKind::Servers) {
                refresh_live_allowed_servers(&handle, &handle.state::<AppState>().mcp);
            }
        }));
}

fn load_confirm_timeout_secs<R: Runtime>(app: &AppHandle<R>) -> CommandResult<u64> {
    Ok(
        crate::security_settings::get(app, CONFIRM_TIMEOUT_SECS_KEY)?
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| mcp_server::DEFAULT_CONFIRM_TIMEOUT.as_secs()),
    )
}

fn is_enabled_setting<R: Runtime>(app: &AppHandle<R>) -> CommandResult<bool> {
    Ok(crate::security_settings::get(app, ENABLED_KEY)?
        .and_then(|v| v.as_bool())
        .unwrap_or(false))
}

/// Synct `state.mcp.token`/`allowed_servers` mit dem persistierten Stand —
/// nötig, weil `AppState`/`McpState::default()` beim App-Start mit einem
/// bedeutungslosen Platzhalter-Token startet (s. dortiger Doc-Kommentar);
/// jeder Command hier ruft das zuerst auf, damit die Live-Werte auch nach
/// einem Neustart wieder mit dem zuletzt gespeicherten Stand übereinstimmen.
///
/// The live token is read and set while holding the MCP runtime lock, which a
/// start also holds from its token check to the marker write. A sync can thus
/// not put the stored token it read before a renewal back over the renewed
/// live value (Spec 0028, §8a).
async fn sync_live_state_from_store(app: &AppHandle, state: &AppState) -> CommandResult<()> {
    sync_live_token_from(
        app,
        &state.mcp,
        state.credential_store.as_ref(),
        state.mcp.plaintext_conversion_confirmed,
    )
    .await?;
    reload_allowed_servers(app, &state.mcp)
}

/// [`sync_live_state_from_store`]'s token part on any runtime and credential
/// store. Never awaits anything that takes the runtime lock again.
async fn sync_live_token_from<R: Runtime>(
    app: &AppHandle<R>,
    mcp: &McpState,
    credentials: &(dyn CredentialStore + Send + Sync),
    conversion_confirmed: bool,
) -> CommandResult<()> {
    let _runtime = mcp.runtime.lock().await;
    let token = load_or_init_token_from(app, credentials, conversion_confirmed)?;
    mcp.token.set(token);
    Ok(())
}

fn reload_allowed_servers<R: Runtime>(app: &AppHandle<R>, mcp: &McpState) -> CommandResult<()> {
    let allowed = load_allowed_servers(app)?;
    *lock_tolerating_poison(&mcp.allowed_servers) = allowed;
    Ok(())
}

/// A start sets `token_suspect` and clears it once the marker is stored, so
/// while the server runs it stays set exactly when the marker write failed.
/// The caller holds the runtime guard (`running` comes from it), so a
/// concurrent start or stop cannot change the flag between the two reads.
fn marker_not_stored(running: bool, mcp: &McpState) -> bool {
    running && mcp.token_suspect.load(std::sync::atomic::Ordering::SeqCst)
}

async fn build_dto(app: &AppHandle, state: &AppState) -> CommandResult<McpServerSettingsDto> {
    build_dto_from(app, &state.mcp, state.credential_store.as_ref()).await
}

/// [`build_dto`] on any runtime and credential store (the tests use a mock
/// runtime).
async fn build_dto_from<R: Runtime>(
    app: &AppHandle<R>,
    mcp: &McpState,
    credentials: &(dyn CredentialStore + Send + Sync),
) -> CommandResult<McpServerSettingsDto> {
    let enabled = is_enabled_setting(app)?;
    let (running, marker_not_stored) = {
        let runtime = mcp.runtime.lock().await;
        let running = runtime.is_some();
        (running, marker_not_stored(running, mcp))
    };
    let token = load_or_init_token_from(app, credentials, mcp.plaintext_conversion_confirmed)?;
    let allowed_server_ids = lock_tolerating_poison(&mcp.allowed_servers)
        .iter()
        .map(|id| id.0.to_string())
        .collect();
    Ok(McpServerSettingsDto {
        enabled,
        running,
        // `/mcp` — der tatsächliche Streamable-HTTP-Pfad, s.
        // `mcp_server::serve_with_limits`'s `nest_service("/mcp", ...)`. Ohne
        // diesen Suffix wäre der angezeigte Wert nicht direkt in eine
        // externe Client-Konfiguration einsetzbar.
        endpoint: format!(
            "http://{}/mcp",
            mcp_server::McpServerConfig::default().bind_addr
        ),
        token,
        allowed_server_ids,
        confirm_timeout_secs: load_confirm_timeout_secs(app)?,
        start_error: *lock_tolerating_poison(&mcp.start_failure),
        marker_not_stored,
    })
}

/// Startet den Server, falls nicht schon einer läuft — ein zweiter
/// `set_mcp_server_enabled(true)`-Aufruf (z. B. durch Doppelklick im UI)
/// ist damit ein No-Op statt eines zweiten Listeners auf demselben Port.
///
/// Spec 0028, §8a: a failed start is not an error of the command. A bind
/// failure renews the token, a marker failure does not; either way the
/// failure shows in the settings (`start_error`).
async fn start_server_if_not_running(
    app: &AppHandle,
    state: &AppState,
) -> CommandResult<Result<(), McpStartFailure>> {
    let backend: Arc<dyn mcp_server::McpBackend> = Arc::new(AppMcpBackend::new(app.clone()));
    let config = mcp_server::McpServerConfig {
        confirm_timeout: std::time::Duration::from_secs(load_confirm_timeout_secs(app)?),
        ..mcp_server::McpServerConfig::default()
    };
    let extensions = app
        .try_state::<Arc<mcp_server::ExtensionSet>>()
        .map(|s| s.inner().clone())
        .unwrap_or_default();
    let tokens = TokenSource {
        credentials: state.credential_store.as_ref(),
        legacy: &SettingsJsonToken { app },
        generate: &generate_token,
        generate_key: &generate_marker_key,
        marker: &SettingsCleanMarker { app },
    };
    Ok(
        app_logic::mcp_token::start::start_server(&state.mcp, config, backend, extensions, &tokens)
            .await,
    )
}

async fn stop_server_if_running(mcp: &McpState) {
    // Take the handle out and release the lock before awaiting the shutdown,
    // so no other MCP settings command waits on it.
    let handle = mcp.runtime.lock().await.take();
    if let Some(handle) = handle {
        handle.shutdown().await;
        tracing::info!(origin = "mcp", "mcp server stopped");
    }
}

#[tauri::command]
pub async fn get_mcp_server_settings(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<McpServerSettingsDto> {
    sync_live_state_from_store(&app, &state).await?;
    build_dto(&app, &state).await
}

#[tauri::command]
pub async fn set_mcp_server_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> CommandResult<McpServerSettingsDto> {
    sync_live_state_from_store(&app, &state).await?;
    crate::security_settings::set_all(&app, &[(ENABLED_KEY, serde_json::json!(enabled))]).await?;

    if enabled {
        let _ = start_server_if_not_running(&app, &state).await?;
    } else {
        stop_server_if_running(&state.mcp).await;
        *lock_tolerating_poison(&state.mcp.start_failure) = None;
    }
    build_dto(&app, &state).await
}

/// Makes `new_token` the live token. A running server holds the port and
/// serves it, so the marker is stored for it; otherwise the next start renews
/// the token (Spec 0028, §8a). Holding the runtime lock keeps a start from
/// running in between.
async fn publish_renewed_token(
    mcp: &app_logic::state::McpState,
    credentials: &(dyn ssh_manager_core::profiles::CredentialStore + Send + Sync),
    marker: &(dyn app_logic::mcp_token::start::CleanMarker + Sync),
    new_token: String,
) {
    let runtime = mcp.runtime.lock().await;
    mcp.token.set(new_token.clone());
    if runtime.is_some() {
        if let Err(err) = app_logic::mcp_token::start::mark_clean(credentials, marker, &new_token) {
            tracing::warn!(origin = "mcp", error = %err.message, "mcp token marker not stored");
        }
    }
}

#[tauri::command]
pub async fn regenerate_mcp_server_token(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<McpServerSettingsDto> {
    // Spec 0101, A12: „Erzeugen und Erneuern schreiben nur in die
    // Datenbank." Das neue Token wird dort auch zurückgelesen — ein
    // Erneuern, das nicht ankommt, ließe den Nutzer mit einem Token
    // dastehen, mit dem sich kein Client anmelden kann.
    let new_token = app_logic::mcp_token::regenerate_token(
        state.credential_store.as_ref(),
        &SettingsJsonToken { app: &app },
        &generate_token,
    )?;
    mark_token_moved(&app)?;
    // Live-Effekt sofort, unabhängig davon, ob der Server gerade läuft
    // (Spec 0028, Abschnitt 9: "invalidiert das alte Token sofort") — ein
    // laufender Server prüft bei jedem Tool-Call gegen `state.mcp.token`,
    // eine explizite Benachrichtigung des Servers ist nicht nötig.
    publish_renewed_token(
        &state.mcp,
        state.credential_store.as_ref(),
        &SettingsCleanMarker { app: &app },
        new_token,
    )
    .await;
    build_dto(&app, &state).await
}

/// Spec 0028, Abschnitt 7/9. `confirm_timeout` wird beim Server-Start in den
/// `SmartSshMcpServer` einkompiliert (s. `mcp_server::config::serve`), lässt
/// sich also anders als das Token nicht am laufenden Server austauschen —
/// ein bereits laufender Server wird deshalb neu gestartet, damit die
/// Änderung ohne manuellen Aus-/Einschalt-Schritt sofort greift (statt nur
/// beim nächsten App-Start). Ein währenddessen wartender MCP-Tool-Call würde
/// dadurch mit einem Verbindungsfehler abbrechen — ein seltener,
/// vertretbarer Trade-off für eine vom Nutzer bewusst in den Einstellungen
/// vorgenommene Änderung, kein automatischer Hintergrundvorgang.
#[tauri::command]
pub async fn set_mcp_server_confirm_timeout_secs(
    app: AppHandle,
    state: State<'_, AppState>,
    secs: u64,
) -> CommandResult<McpServerSettingsDto> {
    crate::security_settings::set_all(&app, &[(CONFIRM_TIMEOUT_SECS_KEY, serde_json::json!(secs))])
        .await?;

    let was_running = state.mcp.runtime.lock().await.is_some();
    if was_running {
        stop_server_if_running(&state.mcp).await;
        let _ = start_server_if_not_running(&app, &state).await?;
    }
    build_dto(&app, &state).await
}

#[tauri::command]
pub async fn set_mcp_server_allowed_servers(
    app: AppHandle,
    state: State<'_, AppState>,
    server_ids: Vec<ServerId>,
) -> CommandResult<McpServerSettingsDto> {
    let ids: HashSet<ServerId> = server_ids.into_iter().collect();
    store_allowed_servers(&app, &ids).await?;
    *lock_tolerating_poison(&state.mcp.allowed_servers) = ids;
    build_dto(&app, &state).await
}

/// Brings the running server and the live state in line with the stored
/// settings: stops the server (a changed time limit or a now-disabled server
/// must not keep serving), reloads the token and allow list, and starts the
/// server again if the stored enabled flag says so. Used at app start and after
/// a backup import replaced the stored security settings. The allow list is
/// emptied first, so a failed read leaves nothing allowed. Errors are logged;
/// the server then stays stopped.
async fn apply_stored_settings(app: &AppHandle, state: &AppState) {
    stop_server_if_running(&state.mcp).await;
    lock_tolerating_poison(&state.mcp.allowed_servers).clear();
    match sync_live_state_from_store(app, state)
        .await
        .and_then(|()| is_enabled_setting(app))
    {
        // Spec 0028, §8a: a failed start shows up as a failed entry in the
        // activity center.
        Ok(true) => match start_server_if_not_running(app, state).await {
            Ok(Ok(())) => {}
            Ok(Err(failure)) => report_start_failure(app, failure),
            Err(err) => {
                tracing::warn!(origin = "mcp", error = %err.message, "mcp start from the stored settings failed");
            }
        },
        Ok(false) => *lock_tolerating_poison(&state.mcp.start_failure) = None,
        Err(err) => {
            tracing::warn!(origin = "mcp", error = %err.message, "mcp settings read failed");
        }
    }
}

/// After a backup import: the MCP server follows the restored settings.
pub(crate) async fn reapply_after_restore(app: &AppHandle, state: &AppState) {
    apply_stored_settings(app, state).await;
}

/// Beim Start und nach dem Entsperren aufgerufen (s.
/// `crate::spawn_post_startup_tasks`): startet den
/// Server automatisch, falls er beim letzten Beenden aktiviert war — ein
/// einmal aktivierter externer Zugriff soll nicht bei jedem Neustart
/// erneut manuell angestoßen werden müssen. Fehler beim Start stehen dem
/// App-Start nicht im Weg (derselbe Fail-safe-Gedanke wie bei
/// `resolve_second_opinion_provider`: lieber kein MCP-Server als ein
/// blockierter App-Start). Spec 0028, §8a: a failed start shows up as a
/// failed entry in the activity center, so the user sees it without
/// opening the settings.
pub async fn autostart_if_enabled(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    apply_stored_settings(app, &state).await;
}

/// Error code of the failed activity; the frontend translates it.
fn start_failure_code(failure: McpStartFailure) -> &'static str {
    // `mcpStartFailureFromCode` in `frontend/src/components/mcpStartFailure.ts`
    // maps these back; `test_start_failure_codes_match_the_frontend` checks it.
    if failure.marker_failed {
        return "mcp_start_marker_failed";
    }
    match (failure.port_in_use, failure.token_renewed) {
        (true, true) => "mcp_start_port_in_use",
        (false, true) => "mcp_start_failed",
        (true, false) => "mcp_start_port_in_use_token_not_renewed",
        (false, false) => "mcp_start_token_not_renewed",
    }
}

fn report_start_failure(app: &AppHandle, failure: McpStartFailure) {
    let handle = crate::activities::activities(app).start(app_logic::activities::ActivitySpec {
        kind: "mcp-server".into(),
        key: "start".into(),
        title_key: "activities.mcpServerTitle".into(),
        ..Default::default()
    });
    handle.fail(
        start_failure_code(failure),
        "The MCP server could not start. See Settings > MCP server.",
    );
}

#[cfg(test)]
mod tests_marker;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::first_run_notice::test_support::{lock, test_app};

    /// Issue #1715: the runtime lock is not held across the shutdown await,
    /// so reading the MCP state does not wait for a slow shutdown.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_runtime_lock_is_free_while_shutdown_is_in_progress() {
        use app_logic::state::McpState;
        use std::time::Duration;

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

        // The token is known to the test, so the stalled request below passes
        // authentication and keeps the graceful shutdown pending until the
        // grace period ends (an unauthenticated one would be answered
        // with 401 and the shutdown would be instant).
        let mcp = Arc::new(McpState {
            token: mcp_server::SharedToken::new("tok"),
            ..McpState::default()
        });
        let limits = mcp_server::ListenerLimits {
            header_read_timeout: Duration::from_secs(300),
            max_connections: 4,
            shutdown_grace: Duration::from_secs(3),
        };
        let config = mcp_server::McpServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            confirm_timeout: Duration::from_secs(5),
        };
        let handle =
            mcp_server::serve_with_limits(config, limits, Arc::new(NoBackend), mcp.token.clone())
                .await
                .unwrap();
        let mut stalled = tokio::net::TcpStream::connect(handle.local_addr)
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stalled, b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: 1000\r\n\r\n{")
            .await
            .unwrap();
        // A completed round trip on a second connection: the accept loop has
        // taken the stalled one by now.
        let mut probe = tokio::net::TcpStream::connect(handle.local_addr)
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::write_all(
            &mut probe,
            b"GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        let mut reply = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut probe, &mut reply)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&reply).contains("401"));
        *mcp.runtime.lock().await = Some(handle);

        let stopper = {
            let mcp = mcp.clone();
            tokio::spawn(async move { stop_server_if_running(&mcp).await })
        };
        // Once the handle is taken the shutdown is running; the lock must be
        // available at that point.
        tokio::time::timeout(Duration::from_secs(2), async {
            while mcp.runtime.lock().await.is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("runtime lock is free while shutdown runs");
        // The stalled request keeps the shutdown pending until the grace
        // period ends; a finished stopper would make this test pass vacuously.
        assert!(!stopper.is_finished(), "shutdown ended before the check");
        stopper.await.unwrap();
    }

    /// Spec 0028, §8a: every failure has its own code, and the frontend
    /// maps each code back to the same failure.
    #[test]
    fn test_start_failure_codes_match_the_frontend() {
        // A Windows checkout may have CRLF line endings.
        let frontend = include_str!(
            "../../../apps/smart-ssh-community/frontend/src/components/mcpStartFailure.ts"
        )
        .replace("\r\n", "\n");
        for port_in_use in [true, false] {
            for token_renewed in [true, false] {
                let code = start_failure_code(McpStartFailure {
                    port_in_use,
                    token_renewed,
                    marker_failed: false,
                });
                let mapping = format!(
                    "case \"{code}\":\n      return {{ portInUse: {port_in_use}, tokenRenewed: {token_renewed}, markerFailed: false }};"
                );
                assert!(
                    frontend.contains(&mapping),
                    "missing in the frontend: {mapping}"
                );
            }
        }
    }

    #[test]
    fn test_marker_failure_has_its_own_frontend_code() {
        let frontend = include_str!(
            "../../../apps/smart-ssh-community/frontend/src/components/mcpStartFailure.ts"
        )
        .replace("\r\n", "\n");
        let code = start_failure_code(McpStartFailure {
            port_in_use: false,
            token_renewed: true,
            marker_failed: true,
        });
        assert_eq!(code, "mcp_start_marker_failed");
        assert!(frontend.contains(&format!(
            "case \"{code}\":\n      return {{ portInUse: false, tokenRenewed: false, markerFailed: true }};"
        )));
    }

    /// Issue #848: `Debug` hides the token but still prints the other fields.
    #[test]
    fn test_settings_dto_debug_hides_token() {
        let dto = McpServerSettingsDto {
            enabled: true,
            endpoint: "http://127.0.0.1:1234".into(),
            running: true,
            token: "tok-s3cr3t-value".into(),
            allowed_server_ids: vec![],
            confirm_timeout_secs: 7,
            start_error: None,
            marker_not_stored: false,
        };
        let shown = format!("{dto:?}");
        assert!(!shown.contains("tok-s3cr3t-value"), "{shown}");
        assert!(shown.contains("127.0.0.1:1234") && shown.contains("[REDACTED]"));
    }

    /// Issue #1719: a backup import replaces the stored allow list and the
    /// enabled flag; the live state follows (`apply_stored_settings` builds on
    /// this) and must not keep serving a server the restored list no longer
    /// allows.
    #[test]
    fn test_reloading_stored_settings_replaces_the_live_allow_list() {
        let app = test_app();
        let handle = app.handle();
        let mcp = McpState::default();
        let old = ServerId::new();
        let kept = ServerId::new();
        mcp.allowed_servers.lock().unwrap().insert(old);
        let db = crate::security_settings::store(handle).unwrap();
        db.set_settings_blocking(&[
            (
                MCP_ALLOWED_SERVERS_KEY,
                serde_json::json!([kept.0.to_string()]),
            ),
            (ENABLED_KEY, serde_json::json!(true)),
        ])
        .unwrap();

        reload_allowed_servers(handle, &mcp).unwrap();
        let run = is_enabled_setting(handle).unwrap();

        assert!(run);
        assert_eq!(*mcp.allowed_servers.lock().unwrap(), HashSet::from([kept]));

        db.set_settings_blocking(&[
            (MCP_ALLOWED_SERVERS_KEY, serde_json::json!([])),
            (ENABLED_KEY, serde_json::json!(false)),
        ])
        .unwrap();
        reload_allowed_servers(handle, &mcp).unwrap();
        let run = is_enabled_setting(handle).unwrap();

        assert!(!run);
        assert!(mcp.allowed_servers.lock().unwrap().is_empty());
    }

    /// Issue #2082: a committed server change (import, change set) reloads the
    /// live allow list from the narrowed stored list; one that cannot be read
    /// empties it.
    #[test]
    fn test_refresh_after_a_server_change_follows_the_stored_list_or_clears() {
        let app = test_app();
        let handle = app.handle();
        let mcp = McpState::default();
        let (gone, kept) = (ServerId::new(), ServerId::new());
        mcp.allowed_servers.lock().unwrap().extend([gone, kept]);
        let db = crate::security_settings::store(handle).unwrap();
        db.set_settings_blocking(&[(
            MCP_ALLOWED_SERVERS_KEY,
            serde_json::json!([kept.0.to_string()]),
        )])
        .unwrap();

        refresh_live_allowed_servers(handle, &mcp);
        assert_eq!(*mcp.allowed_servers.lock().unwrap(), HashSet::from([kept]));

        tauri::async_runtime::block_on(db.close());
        refresh_live_allowed_servers(handle, &mcp);
        assert!(mcp.allowed_servers.lock().unwrap().is_empty());
    }

    /// Issue #1719 (Spec 0101, A12.1), shell side of the token rule: in a new
    /// database (token move marked done) a token planted in `settings.json` is
    /// not adopted; it is removed unread and a fresh one is generated. In a
    /// database whose move is still open the same token is adopted (the
    /// counter-case that shows the marker is what decides).
    #[test]
    fn test_1719_a_new_database_does_not_adopt_a_planted_settings_token() {
        let _guard = lock();
        let planted = "planted-token-0101";
        for (marked_done, adopted) in [(true, false), (false, true)] {
            let app = test_app();
            let handle = app.handle();
            let file = handle
                .store(crate::settings_store::settings_store_file())
                .unwrap();
            file.set(TOKEN_KEY, serde_json::json!(planted));
            let db = crate::security_settings::store(handle).unwrap();
            if marked_done {
                db.mark_mcp_token_done_blocking().unwrap();
            }
            let credentials = app_logic::test_support::InMemoryCredentialStore::new();

            // A confirmed conversion: only the move marker decides here.
            let token = load_or_init_token_from(handle, &credentials, true).unwrap();

            assert_eq!(token == planted, adopted);
            assert!(!token.is_empty());
            assert!(file.get(TOKEN_KEY).is_none(), "the file value is removed");
            assert!(db.migration_state_blocking().unwrap().mcp_token_done);
        }
    }

    /// Spec 0028, Abschnitt 7: Ohne persistierten Wert gilt exakt der
    /// Backend-Default.
    #[test]
    fn test_load_confirm_timeout_secs_defaults_to_backend_default_without_stored_value() {
        let app = test_app();
        let handle = app.handle();

        let secs = load_confirm_timeout_secs(handle).expect("laden darf nicht fehlschlagen");

        assert_eq!(secs, mcp_server::DEFAULT_CONFIRM_TIMEOUT.as_secs());
    }

    /// Ein gespeicherter Wert wird gelesen und ersetzt den Backend-Default.
    #[test]
    fn test_load_confirm_timeout_secs_returns_persisted_value() {
        let app = test_app();
        let handle = app.handle();
        crate::security_settings::store(handle)
            .unwrap()
            .set_settings_blocking(&[(CONFIRM_TIMEOUT_SECS_KEY, serde_json::json!(120u64))])
            .expect("Einstellung konnte nicht gespeichert werden");

        let secs = load_confirm_timeout_secs(handle).expect("laden darf nicht fehlschlagen");

        assert_eq!(secs, 120);
    }

    /// Spec 0028, §8a: the clean marker round-trips through the settings
    /// store, `None` removes the key, and a fresh file has no marker.
    #[test]
    fn test_clean_marker_round_trips_and_a_fresh_file_has_none() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle();
        let marker = SettingsCleanMarker { app: handle };
        let path = settings_store::settings_store_path(handle).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{}").unwrap();
        assert_eq!(marker.load(), None);
        let credentials = app_logic::test_support::InMemoryCredentialStore::default();
        ssh_manager_core::profiles::CredentialStore::set(
            &credentials,
            &ssh_manager_core::profiles::CredentialRef::new(
                ssh_manager_core::profiles::MCP_TOKEN_MARKER_KEY_REF.to_string(),
            ),
            secrecy::SecretString::from("k".repeat(40)),
        )
        .unwrap();
        app_logic::mcp_token::start::mark_clean(&credentials, &marker, "tok").unwrap();
        let stored = marker.load().expect("marker stored");
        assert!(!stored.contains("tok"), "the token is not stored");
        // A fresh read of the file, not the cached store.
        let on_disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(on_disk[TOKEN_CLEAN_KEY], serde_json::json!(stored));
        marker.store(None).unwrap();
        assert_eq!(marker.load(), None);
        let on_disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(on_disk.get(TOKEN_CLEAN_KEY).is_none());

        // Leave a valid file for the next test.
        std::fs::write(&path, b"{}").unwrap();
    }

    /// Issue #40, regression: the hardening must hit the `settings.json`
    /// the store actually reads and writes. It used to build the path from
    /// `app_config_dir`, while `tauri-plugin-store` resolves against
    /// `BaseDirectory::AppData`. On Linux those are different directories
    /// (`~/.config/<id>` vs `~/.local/share/<id>`), so the real file kept
    /// its umask mode (typically 0644). On macOS both directories coincide,
    /// which is why this test only fails against the old code on Linux.
    #[cfg(unix)]
    #[test]
    fn test_harden_settings_store_permissions_targets_the_store_file() {
        use crate::first_run_notice::test_support::lock;
        use std::os::unix::fs::PermissionsExt;
        use tauri_plugin_store::StoreExt;

        let _guard = lock();
        let app = test_app();
        let handle = app.handle();
        let store = handle
            .store(crate::settings_store::settings_store_file())
            .expect("Store");
        store.set(CONFIRM_TIMEOUT_SECS_KEY, serde_json::json!(120u64));
        store.save().expect("Store konnte nicht gespeichert werden");

        let store_path = tauri_plugin_store::resolve_store_path(
            handle,
            crate::settings_store::SETTINGS_STORE_FILE,
        )
        .expect("store path must resolve");
        std::fs::set_permissions(&store_path, std::fs::Permissions::from_mode(0o644))
            .expect("store file must exist after save");

        crate::settings_store::harden_settings_store_permissions(handle);

        let mode = std::fs::metadata(&store_path)
            .expect("store file must still exist")
            .permissions()
            .mode()
            & 0o777;

        store.delete(CONFIRM_TIMEOUT_SECS_KEY);
        let _ = store.save();

        assert_eq!(
            mode,
            0o600,
            "settings.json at {} must be hardened to 0600, was {mode:o}",
            store_path.display()
        );
    }
}
