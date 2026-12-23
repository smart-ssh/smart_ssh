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
