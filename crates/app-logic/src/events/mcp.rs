//! Events of the MCP server integration (Spec 0028).

use serde::Serialize;
use ssh_manager_core::shared::ServerId;

use super::{emit, EventEmitter};
use crate::event_names as names;
use crate::ids::SessionId;

// --- Spec 0028: MCP-Server-Integration --------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct McpActionTabRequestedPayload {
    session_id: SessionId,
    server_id: ServerId,
    /// Spec 0104: `clientInfo.name` des MCP-Clients (`None` ohne Namen) —
    /// für die Tab-Beschriftung "<Client> @ <Server>".
    client_name: Option<String>,
}

/// Spec 0028, Abschnitt 9a / Spec 0104: signalisiert dem Frontend, für die
/// MCP-Sitzung `session_id` einen Tab anzuzeigen (falls noch keiner
/// existiert) — **ohne** zu ihm zu wechseln (Spec 0104, §3: kein
/// Fokus-Wechsel), **bevor** der eigentliche Verbindungsaufbau/die
/// Host-Key-Bestätigung/der Bestätigungsdialog sichtbar werden — sonst
/// könnte eine MCP-Anfrage an einen neuen Server scheitern, ohne dass der
/// Nutzer je die Chance zur Bestätigung bekommt (s. Spec-Text). Nur für die
/// vier aktionsauslösenden Tools ausgelöst, nie für `list_servers`/
/// `get_server_notes` (Abschnitt 9a, letzter Punkt).
pub fn emit_mcp_action_tab_requested(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    server_id: ServerId,
    client_name: Option<String>,
) {
    emit(
        emitter,
        names::MCP_ACTION_TAB_REQUESTED,
        &McpActionTabRequestedPayload {
            session_id,
            server_id,
            client_name,
        },
    );
}
