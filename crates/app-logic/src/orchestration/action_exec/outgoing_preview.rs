//! Issue #1855 (Spec 0002 §7, Spec 0038): the filter preview of an outgoing
//! transform.
//!
//! A registered [`OutgoingTransform`](ssh_manager_core::outgoing::OutgoingTransform)
//! may name the text it will send for a command with every non-secret
//! substitution applied. app-logic then evaluates that text like the original
//! one (same engine, context and escalation facts) and the stricter result
//! decides, so a substitution can never turn a command that needs confirmation
//! into one that runs without it. The preview is only shown to the user (after
//! the session redactor); it never goes to the AI provider or into a prompt.

use ssh_manager_core::ai::OutputRedactor;
use ssh_manager_core::filter::{EvalContext, EvaluationTrace};
use ssh_manager_core::outgoing::ServerScope;
use ssh_manager_core::profiles::{AiAction, ProfileStore};
use ssh_manager_core::risk::RiskAssessment;

use super::risk::risk_assessment_for_action;
use crate::session::Session;

/// The preview of a command and its evaluation.
pub(super) struct OutgoingPreview {
    /// The previewed command; differs from the original and is never sent to
    /// the AI. Shown to the user only after `Session::redactor`.
    pub(super) text: String,
    /// Result of the filter engine for `text`.
    pub(super) evaluation: EvaluationTrace,
    /// The rule-based risk rating of `text`, made once here and reused by the
    /// escalation facts and the card badge (issue #2123).
    pub(super) assessment: Option<RiskAssessment>,
}

/// Issue #2123: an opaque token for the raw text of a preview. The card sends
/// it back with an edit so the edit is bound to the preview as it was, not to
/// the masked text the user saw: a value inside a masked span that changed
/// since still changes the token. Keyed with a per-process random key, so the
/// token tells the frontend nothing about the text.
pub(crate) fn preview_token(raw_preview: &str) -> String {
    use std::hash::BuildHasher;
    static KEY: std::sync::OnceLock<std::collections::hash_map::RandomState> =
        std::sync::OnceLock::new();
    let key = KEY.get_or_init(std::collections::hash_map::RandomState::new);
    format!("{:016x}", key.hash_one(raw_preview))
}

impl OutgoingPreview {
    /// The preview with secret values masked, for the UI.
    pub(super) fn redacted_text(&self, session: &Session) -> String {
        session.redactor.redact_text(&self.text)
    }
}

/// The outgoing transform's server scope (if a transform is registered) and
/// the evaluation of its preview of a command action, with `original_ctx` —
/// the context the original text was evaluated with, so both texts meet the
/// same tags and rules. The preview is `None` for any other action, without a
/// scope or context, and when the transform gives no differing preview (then
/// there is no second evaluation).
pub(super) async fn evaluate_outgoing_preview(
    session: &Session,
    profile_store: &dyn ProfileStore,
    action: &AiAction,
    original_ctx: Option<&EvalContext>,
) -> (Option<ServerScope>, Option<OutgoingPreview>) {
    let scope = if session.safety.outgoing_transform.is_some() {
        Some(super::super::outgoing::outgoing_scope(session, profile_store).await)
    } else {
        None
    };
    let preview = match (action, original_ctx) {
        (AiAction::SuggestCommand { command }, Some(ctx)) => {
            match super::super::outgoing::preview_text(session, scope.as_ref(), command) {
                Some(text) => {
                    let evaluation = session
                        .safety
                        .filter_engine
                        .evaluate_explained(&text, ctx)
                        .await;
                    let assessment = risk_assessment_for_action(&AiAction::SuggestCommand {
                        command: text.clone(),
                    });
                    Some(OutgoingPreview {
                        text,
                        evaluation,
                        assessment,
                    })
                }
                None => None,
            }
        }
        _ => None,
    };
    (scope, preview)
}

/// The evaluation that decides the engine step: the preview's if its decision
/// is strictly stricter than the original's, otherwise the original's. The
/// decision, the matched rule and the rules named for an automatic run all
/// come from this one trace, so they never describe different texts.
pub(super) fn deciding_evaluation(
    original: EvaluationTrace,
    preview: Option<&OutgoingPreview>,
) -> EvaluationTrace {
    match preview {
        Some(p) => crate::confirmation_explain::stricter_trace(original, p.evaluation.clone()),
        None => original,
    }
}
