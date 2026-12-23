//! Issue #2110: the identity of a note an AI note update is proposed against,
//! and the check right before the approved update is applied.

use ssh_manager_core::profiles::ProfileStore;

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
/// resolved or read (the update is then not checked, as before).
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

/// Issue #2110: the check before an approved note update is applied. Only
/// stops the update: a note that cannot be read or a proposal without a base
/// goes on as before.
pub(super) async fn check_note_base(
    reviewed: &ProposalBase,
    target: NoteTarget,
    profile_store: &dyn ProfileStore,
) -> BaseCheck {
    let ProposalBase::Note { .. } = reviewed else {
        return BaseCheck::NotVerifiable;
    };
    match stored_note_content(target, profile_store).await {
        Some(content) if note_base(target, &content) == *reviewed => BaseCheck::Unchanged,
        Some(_) => BaseCheck::Changed,
        None => BaseCheck::NotVerifiable,
    }
}
