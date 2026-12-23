//! Issue #2110: the identity of a note an AI note update is proposed against,
//! and the check right before the approved update is applied.

use ssh_manager_core::audit::{LedgerDecisionOutcome, LedgerEntryContent, LedgerSource};
use ssh_manager_core::profiles::ProfileStore;

use crate::events::{emit_note_shrink_failed_with_code, EventEmitter};
use crate::orchestration::action_exec::emit_action_error;
use crate::orchestration::chat_turn::emit_activity_event;
use crate::orchestration::proposal_base::{ACTION_BASE_CHANGED_NOTE, BASE_CHANGED_NOTE_MESSAGE};
use crate::state::{ActionId, SessionId};

use super::{resolve_note_target, NoteTarget, NoteTargetSelector};
use crate::orchestration::proposal_base::{BaseCheck, ProposalBase};
use crate::session::Session;

/// The stored text of a resolved note target; `None` when it cannot be read.
async fn stored_note_content(
    target: NoteTarget,
    profile_store: &dyn ProfileStore,
) -> Option<String> {
    match target {
        NoteTarget::Server(id) => profile_store.get_server(&id).await.ok().map(|s| s.notes),
        NoteTarget::Group(id) => profile_store.get_group(&id).await.ok().map(|g| g.notes),
    }
}

/// Issue #2110: identity of the note a `ProposeNoteUpdate` for `selector` is
/// proposed against; [`ProposalBase::Unknown`] when the target cannot be
/// resolved or read (an update approved on that basis is refused).
pub(crate) async fn read_note_base(
    selector: NoteTargetSelector,
    session: &Session,
    profile_store: &dyn ProfileStore,
) -> ProposalBase {
    let Ok(target) = resolve_note_target(selector, session.server_id, profile_store).await else {
        return ProposalBase::Unknown;
    };
    match stored_note_content(target, profile_store).await {
        Some(content) => note_base(target, &content),
        None => ProposalBase::Unknown,
    }
}

/// The base of a note with `content` stored at `target`.
fn note_base(target: NoteTarget, content: &str) -> ProposalBase {
    ProposalBase::Note {
        target,
        sha256: crate::orchestration::remote_files::sha256_hex(content.as_bytes()),
    }
}

/// Issue #2110: the base of a note update proposed against `shown`, the note
/// text the confirmation card displays. Used where the card is built from a
/// text read earlier than the base would be (the suggestion on disconnect);
/// [`ProposalBase::Unknown`] when the target does not resolve.
pub(crate) async fn note_base_of_shown(
    selector: NoteTargetSelector,
    session: &Session,
    profile_store: &dyn ProfileStore,
    shown: &str,
) -> ProposalBase {
    match resolve_note_target(selector, session.server_id, profile_store).await {
        Ok(target) => note_base(target, shown),
        Err(_) => ProposalBase::Unknown,
    }
}

/// Issue #2110: the check before an approved note update is applied. A note
/// update always carries a base, so anything that is not the reviewed note
/// refuses it: no base (the target was not resolved or readable when it was
/// proposed), another resolved target, a note that cannot be read now, or
/// different text.
pub(super) async fn check_note_base(
    reviewed: &ProposalBase,
    target: NoteTarget,
    profile_store: &dyn ProfileStore,
) -> BaseCheck {
    match stored_note_content(target, profile_store).await {
        Some(content) if note_base(target, &content) == *reviewed => BaseCheck::Unchanged,
        _ => BaseCheck::Changed,
    }
}

/// Issue #2110: how a refused note update is reported.
pub(crate) struct NoteRefusal<'a> {
    pub(crate) ledger_source: LedgerSource,
    /// Set on a refusal: a later action of the same reply must ask.
    pub(crate) earlier_rejection: &'a std::sync::atomic::AtomicBool,
    /// The refusal goes to the app-wide notice instead of the chat of the
    /// session (the suggestion on disconnect: that session is closed).
    pub(crate) toast: bool,
}

/// Reports a note update whose note changed since the review: the decision is
/// recorded as rejected, a later action of the same reply must ask, and the
/// user gets the notice (chat error, or the app-wide notice for the
/// suggestion on disconnect). Returns what the chat error returns.
pub(super) async fn refuse_changed_note(
    session: &Session,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    persist: bool,
    refusal: &NoteRefusal<'_>,
) -> bool {
    refusal
        .earlier_rejection
        .store(true, std::sync::atomic::Ordering::SeqCst);
    emit_activity_event(
        session,
        refusal.ledger_source,
        LedgerEntryContent::Decision {
            outcome: LedgerDecisionOutcome::Rejected,
            reason: Some(BASE_CHANGED_NOTE_MESSAGE.to_string()),
            code: Some(ACTION_BASE_CHANGED_NOTE.to_string()),
            matched_rule: None,
            matched_rule_origin: None,
        },
        Some(action_id),
    )
    .await;
    if refusal.toast {
        // The suggestion on disconnect has no open chat to show it in.
        emit_note_shrink_failed_with_code(
            emitter,
            session.server_id,
            BASE_CHANGED_NOTE_MESSAGE.to_string(),
            Some(ACTION_BASE_CHANGED_NOTE),
        );
        return true;
    }
    emit_action_error(
        session,
        emitter,
        session_id,
        BASE_CHANGED_NOTE_MESSAGE.to_string(),
        Some(ACTION_BASE_CHANGED_NOTE),
        persist,
    )
    .await
}
