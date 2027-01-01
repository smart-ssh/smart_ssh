//! Vorschlag → Bewertung → Ausführung einer `AiAction` (Spec 0007,
//! Abschnitt 6 ff.) — s. Moduldoc in `orchestration.rs` für den
//! vollständigen Kontext.

#[cfg(any(test, feature = "test-support"))]
mod decide_proposed;
mod decision;
mod execute;
mod injection;
mod logging;
mod outgoing_preview;
mod propose;
mod rejected_action;
mod risk;

#[cfg(any(test, feature = "test-support"))]
pub use decide_proposed::{decide_proposed_command, ProposedCommandDecision};
pub(crate) use execute::{
    emit_action_error, emit_action_error_with_ai_text, emit_action_error_with_server_text,
};
pub(crate) use injection::{
    announce_session_setup_notices, check_for_injected_instructions, INJECTION_REASON_MARKER,
};
pub(crate) use outgoing_preview::preview_token;
pub(crate) use propose::handle_action_proposed;
pub use propose::{handle_mcp_action_proposed, ApprovalObserver, NoApprovalObserver};
pub(crate) use risk::{
    evaluate_again, server_scope_still_holds, state_independent_escalation_code,
};

// Sibling items reach each other (and the test modules) through this module.
use self::{
    decision::*, execute::*, injection::*, logging::*, outgoing_preview::*, rejected_action::*,
    risk::*,
};
use super::outgoing::EvaluatedOutgoing;
use super::pending_confirmation::PendingConfirmation;

// Imports the test modules below reach through `use super::*`.
#[cfg(test)]
use uuid::Uuid;

#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use ssh_manager_core::ai::{
    truncate_for_second_opinion, ChatMessage, MessageContent, OutputRedactor, RejectionReason,
    Role, DEFAULT_SECOND_OPINION_MAX_LEN,
};
#[cfg(test)]
use ssh_manager_core::audit::{LedgerEntryContent, LedgerSource};
#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use ssh_manager_core::filter::{
    exceeds_command_length_limit, Decision, EvalContext, EvaluationTrace, RuleId, RuleOrigin,
    DEFAULT_MAX_COMMAND_LENGTH,
};
#[cfg(test)]
use ssh_manager_core::profiles::{AiAction, PostIngestPolicy, ProfileStore};
#[cfg(test)]
use ssh_manager_core::risk::{RiskAssessment, RiskLevel, RuleBasedRiskClassifier};
#[cfg(test)]
use ssh_manager_core::ssh::SshError;
#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use ssh_manager_core::ssh::{CommandOutput, ExecOutcome};

#[cfg(test)]
use ssh_manager_core::profiles::NoteTargetSelector;

#[cfg(test)]
use crate::confirmation::ConfirmationRegistry;
#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use crate::confirmation_settled::emit_settled_for_rejection;
#[cfg(test)]
use crate::dto::{ActionOrigin, ActionUserDecision};
#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use crate::events::{
    emit_action_decision_escalated, emit_chat_action_proposed, emit_chat_action_result,
    emit_chat_error, emit_chat_injection_check, emit_risk_assessment_updated, ActionResultPayload,
    EventEmitter, InjectionCheckState,
};
#[cfg(test)]
use crate::session::Session;
#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use crate::state::{ActionId, SessionId};

#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use super::approval::{ApprovedAction, ApprovedCommand};
#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use super::chat_turn::{
    emit_activity, ledger_source_for_origin, push_history_scoped, wait_for_ai_request_slot,
    wait_for_rate_limit_budget, PENDING_ACTION_CONFIRM_TIMEOUT,
};
#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use super::notes::{execute_note_update, note_target_preview_for_action};
#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use super::pending_confirmation::ANOTHER_CONFIRMATION_PENDING_MESSAGE;
#[cfg(test)]
#[expect(unused_imports, reason = "reached by sibling tests via `use super::*`")]
use super::remote_files::{
    execute_read_remote_file, execute_write_remote_file, previous_file_for_action,
};

// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_core;
#[cfg(test)]
mod tests_note_gate;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_action_error;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_decision_steps;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_check_unavailable;
#[cfg(test)]
mod tests_edit_fail_closed;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_chat_file_backups;
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_files_and_ledger;
#[cfg(test)]
mod tests_sudo_backup;
#[cfg(test)]
mod tests_sudo_backup_leftover;
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_sudo_ending;
#[cfg(test)]
mod tests_sudo_fallback_quoting;
// Test code exception to the `deny` (see `orchestration.rs`, module head).
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_activity;
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_activity_connection;
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_backup_reread;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_decide;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_outgoing;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_preview_display;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_pending_confirmation;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_pending_requests;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_red_risk;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_red_risk_second_opinion;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_not_assessable;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_escalation_log;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_escalation;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_live_output;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_auto_exec_rules;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_server_tags;
// Test code exception to the `deny` (see `orchestration.rs`, module head).
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_run_recheck;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_command_shell;

#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_sudo_password_decision;

#[cfg(test)]
mod tests_path_normalisation;

// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
mod tests_propose_steps;

/// Spec 0088, A1.4: Die Entscheidung der Filter-Engine, angereichert um das
/// bereits registrierte Warten.
///
/// Spiegelt `Decision` Variante für Variante, trägt im `Confirm`-Zweig aber
/// zusätzlich den [`PendingConfirmation`]-Guard. Die Invariante trägt der
/// Typ: Ein `Confirm`-Zweig ohne Empfänger lässt sich nicht konstruieren.
pub(super) enum PreparedDecision<'a> {
    AutoExec,
    Deny {
        reason: String,
        code: String,
    },
    Confirm {
        reason: String,
        code: String,
        pending: PendingConfirmation<'a>,
        /// The report that the user is asked (issue #1709), started where the
        /// confirmation is shown and ended when the wait is cleaned up. Set
        /// right after the announcement, so a slow second opinion cannot delay
        /// it (issue #1845); `None` until then or when nobody listens.
        notice: Option<crate::pending_request_notifier::PendingRequestGuard>,
    },
}

/// Test helper: a store with nothing in it that outlives the call expression.
#[cfg(test)]
fn empty_store() -> &'static crate::test_support::InMemoryProfileStore {
    Box::leak(Box::default())
}
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_error_fencing;
#[cfg(test)]
mod tests_injection_reason;
#[cfg(test)]
mod tests_injection_streams;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_capabilities;
