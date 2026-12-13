//! Issue #1855 (Spec 0002 §7, Spec 0038): the filter preview of an outgoing
//! transform.
//!
//! A registered [`OutgoingTransform`](ssh_manager_core::outgoing::OutgoingTransform)
//! may name the text it will send for a command with every non-secret
//! substitution applied. The core then evaluates that text like the original
//! one (same engine, context and escalation facts) and keeps the stricter
//! result, so a substitution can never turn a command that needs confirmation
//! into one that runs without it. The preview is only shown to the user (after
//! the session redactor); it never goes to the AI provider or into a prompt.

use super::*;

use ssh_manager_core::ai::OutputRedactor;
use ssh_manager_core::filter::{Decision, EvalContext, EvaluationTrace};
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

/// Evaluates the preview of a command action with the filter engine, with the
/// same tags and context as the original. `None` for any other action, without
/// a transform, and when the transform gives no differing preview (then there
/// is no second evaluation).
pub(super) async fn evaluate_outgoing_preview(
    session: &Session,
    profile_store: &dyn ProfileStore,
    scope: Option<&ServerScope>,
    action: &AiAction,
) -> Option<OutgoingPreview> {
    let AiAction::SuggestCommand { command } = action else {
        return None;
    };
    let text = preview_text(session, scope, command)?;
    let (tags, _tags_unavailable) = server_tags_lookup(session, profile_store).await;
    let ctx = EvalContext {
        server_id: session.server_id,
        tags,
    };
    let evaluation = session
        .safety
        .filter_engine
        .evaluate_explained(&text, &ctx)
        .await;
    Some(OutgoingPreview { text, evaluation })
}

/// Merges the preview into the engine decision: the stricter of both.
pub(super) fn stricter_with_preview(
    original: Decision,
    preview: Option<&OutgoingPreview>,
) -> Decision {
    match preview {
        Some(p) => original.stricter(p.evaluation.decision.clone()),
        None => original,
    }
}
