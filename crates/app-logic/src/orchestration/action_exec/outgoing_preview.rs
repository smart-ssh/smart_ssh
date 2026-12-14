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
use ssh_manager_core::outgoing::{OutgoingKind, ServerScope};
use ssh_manager_core::profiles::{AiAction, ProfileStore};

use crate::session::Session;

/// The preview of a command and its evaluation.
pub(super) struct OutgoingPreview {
    /// The previewed command; differs from the original and is never sent to
    /// the AI. Shown to the user only after `Session::redactor`.
    pub(super) text: String,
    /// Result of the filter engine for `text`.
    pub(super) evaluation: EvaluationTrace,
}

impl OutgoingPreview {
    /// The action the escalation facts are read from.
    pub(super) fn action(&self) -> AiAction {
        AiAction::SuggestCommand {
            command: self.text.clone(),
        }
    }

    /// The preview with secret values masked, for the UI.
    pub(super) fn redacted_text(&self, session: &Session) -> String {
        session.redactor.redact_text(&self.text)
    }
}

/// The preview of `command`, if a transform is registered, `scope` is given
/// and the transform returns a text that differs from the original. Pure query.
fn preview_text(session: &Session, scope: Option<&ServerScope>, command: &str) -> Option<String> {
    let (transform, scope) = (session.safety.outgoing_transform.as_ref()?, scope?);
    transform
        .filter_preview(scope, OutgoingKind::Command, command)
        .filter(|preview| preview != command)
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
            match preview_text(session, scope.as_ref(), command) {
                Some(text) => {
                    let evaluation = session
                        .safety
                        .filter_engine
                        .evaluate_explained(&text, ctx)
                        .await;
                    Some(OutgoingPreview { text, evaluation })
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
        Some(p)
            if original
                .decision
                .clone()
                .stricter(p.evaluation.decision.clone())
                != original.decision =>
        {
            p.evaluation.clone()
        }
        _ => original,
    }
}
