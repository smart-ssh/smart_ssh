//! Tauri-Events Richtung Frontend (Spec 0007, Abschnitt 5) und die
//! Abstraktion, über die die Orchestrierungs-Logik (`crate::orchestration`)
//! sie sendet.
//!
//! **`EventEmitter`-Trait statt direkt `tauri::AppHandle`**: die
//! Kernschleifen-Logik aus Abschnitt 6 soll gegen `MockAiProvider`/
//! `MockSshTransport` unit-testbar sein, ganz ohne echte Tauri-Runtime. Ein `dyn EventEmitter` lässt sich dafür
//! durch ein simples `TestEmitter` (unten, hinter `test-support`) ersetzen, das
//! nur sammelt statt tatsächlich zu senden — `tauri::AppHandle` selbst ist
//! außerhalb einer laufenden App nicht sinnvoll konstruierbar.
//!
//! Payload-Serialisierung liegt bewusst in Value-Form im Trait (statt
//! generisch `impl Serialize`), damit der Trait dyn-kompatibel bleibt.
//!
//! Spec 0084, §4: Dieses Modul ist Tauri-frei. Die `EventEmitter`-Impl für
//! Tauri liegt in `app_shell::event_emitter::TauriEventEmitter` (ein
//! Newtype; die Orphan-Rule verbietet eine Impl für den fremden Typ
//! `tauri::AppHandle`).

use serde::Serialize;
use ssh_manager_core::shared::ServerId;
use uuid::Uuid;

use crate::event_names as names;
use crate::ids::SessionId;

pub trait EventEmitter: Send + Sync {
    fn emit_event(&self, event: &str, payload: serde_json::Value);
    /// Fired once when an action is approved, before it runs (MCP timeout, issue #1630).
    fn action_approved(&self) {}
}

pub(crate) fn emit<T: Serialize>(emitter: &dyn EventEmitter, event: &str, payload: &T) {
    match serde_json::to_value(payload) {
        Ok(value) => emitter.emit_event(event, value),
        // Log the event name and the error category only: the error text
        // of a failing `Serialize` impl could quote payload content.
        Err(err) => tracing::error!(
            event,
            category = ?err.classify(),
            "event payload not serializable"
        ),
    }
}

pub use crate::status::ConnectionStatus;
mod chat;
pub mod connect_warnings;
mod host_key;
mod mcp;
mod notes;
mod sftp;
#[cfg(feature = "ts-export")]
pub(crate) use host_key::HostKeyVerificationNeededPayload;
pub use host_key::{emit_host_key_verification_needed, HostKeyKind};

pub use chat::*;
pub use mcp::*;
pub use notes::*;
pub use sftp::*;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct DataChangedPayload<'a> {
    kinds: &'a std::collections::BTreeSet<ssh_manager_core::data_change::DataKind>,
}

/// Issue #672: `data-changed` — one coalesced notification after committed
/// changes to the user data set. The payload carries the entity kinds only,
/// never content, IDs or names.
pub fn emit_data_changed(
    emitter: &dyn EventEmitter,
    kinds: &std::collections::BTreeSet<ssh_manager_core::data_change::DataKind>,
) {
    emit(emitter, names::DATA_CHANGED, &DataChangedPayload { kinds });
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ConnectionStatusChangedPayload {
    session_id: SessionId,
    status: ConnectionStatus,
    reason: Option<String>,
}

pub fn emit_connection_status_changed(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    status: ConnectionStatus,
    reason: Option<String>,
) {
    emit(
        emitter,
        names::CONNECTION_STATUS_CHANGED,
        &ConnectionStatusChangedPayload {
            session_id,
            status,
            reason,
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatSessionChangedPayload {
    session_id: SessionId,
    chat_session_id: Option<String>,
}

/// Issue #611: the persisted chat session a runtime session currently uses
/// (`None`: local pseudo-server or no-persist). Sent at connect/resume,
/// after a reconnect and after "New Chat". Ids only, no content.
pub fn emit_chat_session_changed(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    chat_session_id: Option<Uuid>,
) {
    emit(
        emitter,
        names::CHAT_SESSION_CHANGED,
        &ChatSessionChangedPayload {
            session_id,
            chat_session_id: chat_session_id.map(|id| id.to_string()),
        },
    );
}

/// Issue #37: warum eine Host-Key-Abfrage im Backend geendet hat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum HostKeyPromptEndReason {
    /// Der Nutzer hat über `confirm_host_key` entschieden.
    Decided,
    /// Frist abgelaufen — gilt als Ablehnung (Spec 0068, Teil 5b).
    TimedOut,
    /// Wartender aufgegeben (Neu-Registrierung, App-Ende) — Abbruch.
    Abandoned,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct HostKeyVerificationEndedPayload {
    session_id: SessionId,
    prompt_id: u64,
    reason: HostKeyPromptEndReason,
}

/// Issue #37: das Backend wartet nicht mehr auf die Abfrage `prompt_id`
/// (jeder Ausgang des Wartens, auch `Decided`). Rein informativ fürs
/// Frontend — schließt dort die passende Abfrage; an der Vertrauens-
/// entscheidung ändert das Ereignis nichts.
pub fn emit_host_key_verification_ended(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    prompt_id: u64,
    reason: HostKeyPromptEndReason,
) {
    emit(
        emitter,
        names::HOST_KEY_VERIFICATION_ENDED,
        &HostKeyVerificationEndedPayload {
            session_id,
            prompt_id,
            reason,
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ConnectProgressPayload {
    attempt_id: String,
    server_id: ServerId,
    /// 1-based retry counter; a new attempt starts a fresh step list.
    attempt: u32,
    steps: Vec<ssh_manager_core::ssh::ConnectStepSnapshot>,
}

/// Issue #546: live progress of a running `connect` — the full current step
/// snapshot, emitted whenever a step starts, changes, succeeds or fails.
/// UI only: observing, never deciding. Steps carry no secrets (see
/// `ConnectStepSnapshot`).
pub fn emit_connect_progress(
    emitter: &dyn EventEmitter,
    attempt_id: &str,
    server_id: ServerId,
    attempt: u32,
    steps: Vec<ssh_manager_core::ssh::ConnectStepSnapshot>,
) {
    emit(
        emitter,
        names::CONNECT_PROGRESS,
        &ConnectProgressPayload {
            attempt_id: attempt_id.to_string(),
            server_id,
            attempt,
            steps,
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct TerminalOutputPayload {
    session_id: SessionId,
    /// Base64-kodiert statt als JSON-Zahlenarray: Terminal-Output kann
    /// hochfrequent/umfangreich sein (z. B. `cat` einer großen Datei) — ein
    /// JSON-Array von Bytes wäre um ein Vielfaches größer als nötig. Rohe
    /// Bytes (nicht lossy-UTF8-dekodiert) sind zudem nötig, damit
    /// mehrbyte-/Escape-Sequenzen, die zufällig an einer Chunk-Grenze
    /// zerschnitten werden, nicht korrumpiert werden.
    data: String,
}

pub fn emit_terminal_output(emitter: &dyn EventEmitter, session_id: SessionId, data: &[u8]) {
    use base64::Engine;
    emit(
        emitter,
        names::TERMINAL_OUTPUT,
        &TerminalOutputPayload {
            session_id,
            data: base64::engine::general_purpose::STANDARD.encode(data),
        },
    );
}

/// Payload of every chat event that carries only the session id.
// Spec 0084, A5: auch von `app-shell`s Tests gebraucht (`commands::chat`,
// `mcp_backend`), deshalb hinter `test-support` statt reinem
// `#[cfg(test)]` — sonst wäre `TestEmitter` außerhalb dieser Crate nicht
// sichtbar.
#[cfg(any(test, feature = "test-support"))]
pub struct TestEmitter {
    pub events: std::sync::Mutex<Vec<(String, serde_json::Value)>>,
    /// Issue #694: `chat-ai-request-started` is a pure UI hint (wait line)
    /// that precedes every request; it is dropped unless a test asks for it,
    /// so the many tests asserting the exact event sequence of a turn stay
    /// about the turn.
    pub record_request_started: bool,
}

#[cfg(any(test, feature = "test-support"))]
impl TestEmitter {
    pub fn recording_request_started() -> Self {
        Self {
            record_request_started: true,
            ..Self::default()
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Default for TestEmitter {
    fn default() -> Self {
        Self {
            events: std::sync::Mutex::new(Vec::new()),
            record_request_started: false,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl EventEmitter for TestEmitter {
    fn emit_event(&self, event: &str, payload: serde_json::Value) {
        if event == names::CHAT_AI_REQUEST_STARTED && !self.record_request_started {
            return;
        }
        ssh_manager_core::sync::lock_tolerating_poison(&self.events)
            .push((event.to_string(), payload));
    }
}

#[cfg(test)]
mod payload_shape;
#[cfg(test)]
mod tests;
