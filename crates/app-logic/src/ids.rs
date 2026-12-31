//! Leaf module: identifiers shared by `dto`, `state` and `events` without
//! making them depend on each other.

use uuid::Uuid;

pub type SessionId = Uuid;

/// Kennung eines einzelnen `chat-action-proposed`-Vorschlags innerhalb
/// einer Session — global eindeutig (nicht nur pro Session), damit
/// `AppState.pending_action_confirmations` eine flache Map bleiben kann statt
/// verschachtelt nach `SessionId` sortieren zu müssen.
pub type ActionId = Uuid;

/// Id of one terminal of a session (issue #2241), chosen by the frontend. It
/// only ever addresses a terminal of the session it was opened in.
pub type TerminalId = Uuid;
