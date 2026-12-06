//! Leaf module (Issue #868): identifiers shared by `dto`, `state` and
//! `events` without making them depend on each other. `state` re-exports
//! [`SessionId`] and [`ActionId`], so the old paths `crate::state::SessionId`
//! and `crate::state::ActionId` keep working.

use uuid::Uuid;

pub type SessionId = Uuid;

/// Kennung eines einzelnen `chat-action-proposed`-Vorschlags innerhalb
/// einer Session — global eindeutig (nicht nur pro Session), damit
/// `AppState.pending_action_confirmations` eine flache Map bleiben kann statt
/// verschachtelt nach `SessionId` sortieren zu müssen.
pub type ActionId = Uuid;
