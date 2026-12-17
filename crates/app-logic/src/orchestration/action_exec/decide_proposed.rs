//! Test entry that returns the decision of a proposed command (issue #2244).
//!
//! It runs the production steps of `handle_action_proposed` that decide —
//! `evaluate_action` (engine, tags, rules) and `apply_escalations` (outgoing
//! preview, escalation chain) — and stops there: nothing is announced,
//! persisted, confirmed or sent to the transport. It decides nothing itself.
//!
//! Left out on purpose, because they run after the confirmation is registered
//! and announced: the second-opinion escalation (it needs the provider call and
//! a registered confirmation), the stop-before-auto-exec check and the
//! capability refusal. A session with a second-opinion provider can therefore
//! be stricter in the real path than the decision returned here.

use ssh_manager_core::filter::Decision;
use ssh_manager_core::profiles::{AiAction, ProfileStore};

use crate::confirmation::ConfirmationRegistry;
use crate::dto::ActionOrigin;
use crate::events::TestEmitter;
use crate::session::Session;

use super::*;

/// What the production chain decides for a proposed command.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ProposedCommandDecision {
    /// The decision after the rules, tags and outgoing-preview escalations,
    /// before the second opinion, the stop check and the capability refusal
    /// (see the module docs), with its reason and reason code.
    pub decision: Decision,
    /// The preview an outgoing transform named, with secret values masked by
    /// the session redactor (what the confirmation card would show).
    pub preview: Option<String>,
}

impl ProposedCommandDecision {
    /// The reason code of a `Confirm` or `Deny`; `None` for `AutoExec`.
    pub fn code(&self) -> Option<&str> {
        match &self.decision {
            Decision::AutoExec => None,
            Decision::Confirm { code, .. } | Decision::Deny { code, .. } => Some(code),
        }
    }
}

/// Decides `command` as an AI proposal on `session` through the same
/// functions as the production propose path, including the outgoing preview
/// of the transform registered on the session.
///
/// Like a real proposal it consumes the one-shot flags the escalation names
/// (e.g. a pending injection suspicion).
pub async fn decide_proposed_command(
    session: &Session,
    profile_store: &dyn ProfileStore,
    command: &str,
) -> ProposedCommandDecision {
    let action = AiAction::SuggestCommand {
        command: command.to_string(),
    };
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let earlier_rejection = std::sync::atomic::AtomicBool::new(false);
    let ctx = ProposeCtx {
        session,
        session_id: uuid::Uuid::new_v4(),
        emitter: &emitter,
        approvals: &NoApprovalObserver,
        profile_store,
        action_confirmations: &confirmations,
        origin: ActionOrigin::Internal,
        earlier_rejection: &earlier_rejection,
        action_id: uuid::Uuid::new_v4(),
        persist: false,
    };
    let (evaluation, tags_unavailable, eval_ctx) =
        evaluate_action(session, &action, profile_store).await;
    let escalated = apply_escalations(
        &ctx,
        &action,
        evaluation,
        tags_unavailable,
        eval_ctx.as_ref(),
    )
    .await;
    ProposedCommandDecision {
        decision: escalated.decision,
        preview: escalated.preview.map(|p| p.redacted_text(session)),
    }
}
