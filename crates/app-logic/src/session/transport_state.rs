//! Connection and turn-control state of a session: terminal, status,
//! auto reconnect, pending action, chat turn, auto-continue stop.

use std::sync::{Arc, Mutex as StdMutex};

use tokio::sync::mpsc;

use crate::confirmation::ConfirmationRegistry;
use crate::events::ConnectionStatus;
use crate::state::ActionId;

use super::{ChatTurnState, TerminalCommand};

/// Issue #871: connection status and turn control of a session (terminal
/// channel, status, reconnect state, pending action, running chat turn,
/// auto-continue stop, cancellation registry).
pub struct TransportState {
    /// `Some`, sobald `open_terminal` den Aktor gestartet hat.
    /// `terminal_input`/`terminal_resize` senden darüber; `None` (noch kein
    /// `open_terminal` aufgerufen, oder Kanal bereits geschlossen) wird als
    /// Anwenderfehler zurückgemeldet statt zu blockieren.
    pub terminal: StdMutex<Option<mpsc::Sender<TerminalCommand>>>,
    /// Spec 0017, Abschnitt 2: `list_sessions()`-Statusfeld. Startet bei
    /// `Connected` (`Session` wird erst nach erfolgreichem Verbindungsaufbau
    /// konstruiert, s. `app_shell::commands::connect`) und wird von
    /// `spawn_terminal_actor` auf `Disconnected` gesetzt, sobald der
    /// Terminal-Aktor unerwartet endet (Netzwerkfehler/Verbindungsabbruch) —
    /// ein expliziter `disconnect()`-Aufruf entfernt die Session ohnehin
    /// komplett aus `SessionManager`, dort ist kein Status-Update nötig.
    /// Eigener `StdMutex` statt z. B. eines `AtomicU8`: `ConnectionStatus`
    /// ist ein einfaches Copy-Enum, aber kein Integer — ein Mutex bleibt
    /// hier die geradlinigste Wahl, analog zu `terminal` oben.
    pub status: StdMutex<ConnectionStatus>,
    /// Issue #356, Spec 0107 §8: state of the automatic reconnect.
    pub auto_reconnect: crate::auto_reconnect::AutoReconnectState,
    /// Spec 0027: derselbe `Arc` wie `AppState.running_command_
    /// cancellations` — ein billiger Klon bei `connect()`, damit
    /// `orchestration::execute_suggested_command` (die nur `&Session`
    /// bekommt, kein `AppState`) einen laufenden Abbruch registrieren kann,
    /// ohne die Signaturen von `run_chat_turn`/`run_one_round`/
    /// `handle_action_proposed` anfassen zu müssen (s. Doc-Kommentar auf
    /// `AppState.running_command_cancellations`).
    pub running_command_cancellations: Arc<ConfirmationRegistry<ActionId, ()>>,
    /// Spec 0017, Abschnitt 5: `Some(action_id)`, während diese Session auf
    /// eine `Confirm`-Bestätigung wartet (gesetzt in
    /// `crate::orchestration::handle_action_proposed`, gelöscht sobald die
    /// wartende `rx.await` dort zurückkehrt) — die Grundlage für
    /// `SessionSummaryDto.has_pending_action`, den Tab-Indikator im
    /// Frontend. **Nicht** für den Disconnect-Notiz-Vorschlag (Spec 0010)
    /// verwendet: der läuft bewusst erst, nachdem die Session bereits aus
    /// `SessionManager` entfernt wurde, und ist als App-weite Benachrichtigung
    /// (`note-update-suggested`) ohnehin nie an einen Tab gebunden.
    pub pending_action: StdMutex<Option<ActionId>>,
    /// Issue #2109: every action confirmation currently open on this
    /// session (chat and MCP share it), inserted at registration with its
    /// origin and removed by the `PendingConfirmation` guard on any exit.
    /// A reconnect or a close rejects all of them (issue #2502); ending an
    /// MCP session only those of origin `Mcp`. `pending_action` stays the
    /// single tab-bar indicator.
    pub open_actions: StdMutex<std::collections::HashMap<ActionId, ConfirmationOrigin>>,
    /// Spec 0066, §2: ob gerade ein Chat-Turn läuft, und welche
    /// Nutzer-Nachrichten währenddessen eingereiht wurden. Beides unter
    /// EINEM Lock, damit keine Nachricht zwischen "Warteschlange leer" und
    /// "Turn beendet" verloren gehen kann.
    pub chat_turn: StdMutex<ChatTurnState>,
    /// Spec 0021, Abschnitt 5 / Spec 0066, §1: gesetzt über
    /// [`Session::request_auto_continue_stop`] (`app_shell::commands::
    /// stop_auto_continuation`). Beendet die Fortsetzungskette und bricht
    /// einen laufenden KI-Stream bzw. die Wartezeit vor dem Send sofort ab
    /// (`crate::orchestration::run_one_round`); ein offener
    /// Bestätigungsdialog und ein bereits laufendes Kommando bleiben
    /// unangetastet. Zurückgesetzt in `app_shell::commands::
    /// send_chat_message_impl` beim Start eines Turns, atomar mit
    /// `chat_turn.running`.
    pub auto_continue_stop: std::sync::atomic::AtomicBool,
    /// Spec 0066, §1: weckt eine laufende Runde auf, sobald
    /// `auto_continue_stop` gesetzt wird, damit ein laufender KI-Stream
    /// sofort abgebrochen wird statt erst an der nächsten Rundengrenze.
    /// Immer über [`Session::request_auto_continue_stop`] setzen.
    pub auto_continue_stop_notify: tokio::sync::Notify,
    /// Issue #1296 / Spec 0021, Abschnitt 4: set when the user genuinely
    /// decided on a chat confirmation prompt (approve, edit-then-approve,
    /// deny; never timeout, reconnect or dropped sender). `run_chat_turn`
    /// takes and clears it after each round and restarts its auto-
    /// continuation count. Set only in the confirmation path, never from
    /// AI, tool or command output.
    pub user_decided_in_turn: std::sync::atomic::AtomicBool,
}

/// Issue #2502: who proposed an open action confirmation, so that ending
/// an MCP session rejects only its own and not the chat's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmationOrigin {
    Chat,
    Mcp,
}
