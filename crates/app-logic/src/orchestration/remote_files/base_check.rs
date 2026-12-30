//! Issue #2110: reading the identity of a write target, once when the write is
//! proposed and again right before an approved write.

use std::sync::atomic::{AtomicBool, Ordering};

use ssh_manager_core::audit::LedgerSource;
use ssh_manager_core::ssh::SshError;

use super::location::resolve_location;
use super::{ensure_sftp_open, hash_old_content, OldContentHash, Session, MAX_PREVIEW_FILE_BYTES};
use crate::events::EventEmitter;
use crate::orchestration::action_exec::emit_action_error;
use crate::orchestration::outgoing::EvaluatedOutgoing;
use crate::orchestration::proposal_base::{
    BaseCheck, FileIdentity, ProposalBase, ACTION_BASE_CHANGED_FILE, BASE_CHANGED_FILE_MESSAGE,
};
use crate::state::{ActionId, SessionId};

/// The target of a write as it is now. [`ProposalBase::Unknown`] when SFTP is
/// not available or `stat` fails for another reason than a missing file.
///
/// The content is hashed only up to the preview cap (the preview shows nothing
/// larger either); a larger or unreadable file is identified by `stat` size
/// and modification time alone.
pub(crate) async fn read_file_base(session: &Session, path: &str) -> ProposalBase {
    if ensure_sftp_open(session).await.is_err() {
        return ProposalBase::Unknown;
    }
    let mut guard = session.lock_sftp().await;
    let Some(sftp) = guard.sftp() else {
        return ProposalBase::Unknown;
    };
    // Before the content: what is read below is then never older than the
    // recorded location.
    let location = resolve_location(sftp, path).await;
    let entry = match sftp.stat(path).await {
        Ok(entry) => entry,
        Err(SshError::SftpNoSuchFile(_)) => return ProposalBase::FileAbsent { location },
        Err(_) => return ProposalBase::Unknown,
    };
    let size = entry.size_reported.then_some(entry.size);
    let sha256 = match size {
        Some(size) if size <= MAX_PREVIEW_FILE_BYTES && !entry.is_dir => {
            match hash_old_content(sftp, path, size).await {
                OldContentHash::Hash(hash) => Some(hash),
                OldContentHash::Unreadable | OldContentHash::Exceeded => None,
            }
        }
        _ => None,
    };
    ProposalBase::File(FileIdentity {
        size,
        modified: entry.modified,
        sha256,
        location,
    })
}

/// Compares the target of an approved write with what the user reviewed.
/// Never turns a refusal into an approval: the result only decides whether
/// the write is stopped.
pub(crate) async fn check_file_base(
    session: &Session,
    path: &str,
    reviewed: &ProposalBase,
) -> BaseCheck {
    if matches!(reviewed, ProposalBase::Unknown) {
        return BaseCheck::NotVerifiable;
    }
    let now = read_file_base(session, path).await;
    // The same content somewhere else is not the reviewed file.
    if reviewed.location().is_some() && reviewed.location() != now.location() {
        return BaseCheck::Changed;
    }
    let check = match (reviewed, now) {
        // A base was read when the write was proposed: a target that cannot
        // be read now is not shown to be the same, so the write stops.
        (_, ProposalBase::Unknown) => BaseCheck::Changed,
        (ProposalBase::FileAbsent { .. }, ProposalBase::FileAbsent { .. }) => BaseCheck::Unchanged,
        (ProposalBase::File(before), ProposalBase::File(now)) => before.compare(&now),
        // Created, deleted or no longer a file since the review.
        _ => BaseCheck::Changed,
    };
    // Without a reviewed location nothing shows it is the same file.
    if check == BaseCheck::Unchanged && reviewed.location().is_none() {
        return BaseCheck::NotVerifiable;
    }
    check
}

/// The check before an approved write. `Err(handled)` when the file changed
/// since the review: the refusal is reported (chat error and activity event)
/// and the write must not go on. A proposal without a base (nothing was
/// readable then) is not checked.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(super) async fn check_or_refuse(
    session: &Session,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    path: &str,
    evaluated: &EvaluatedOutgoing,
    persist: bool,
    ledger_source: LedgerSource,
    earlier_rejection: &AtomicBool,
) -> Result<BaseCheck, bool> {
    let check = check_file_base(session, path, &evaluated.base).await;
    if check != BaseCheck::Changed {
        return Ok(check);
    }
    Err(refuse_changed(
        session,
        emitter,
        session_id,
        action_id,
        path,
        persist,
        ledger_source,
        earlier_rejection,
    )
    .await)
}

/// Reports the refusal of a write whose target changed since the review: the
/// activity event of the failed write, the chat error and the flag that makes
/// later actions of the reply ask. Returns what the chat error returns.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(super) async fn refuse_changed(
    session: &Session,
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    action_id: ActionId,
    path: &str,
    persist: bool,
    ledger_source: LedgerSource,
    earlier_rejection: &AtomicBool,
) -> bool {
    // Like any rejected action: a later action of the same reply is not run
    // without a confirmation (Spec 0068, Teil 4).
    earlier_rejection.store(true, Ordering::SeqCst);
    session
        .emit_file_write_failed(ledger_source, action_id, path, ACTION_BASE_CHANGED_FILE)
        .await;
    emit_action_error(
        session,
        emitter,
        session_id,
        BASE_CHANGED_FILE_MESSAGE.to_string(),
        Some(ACTION_BASE_CHANGED_FILE),
        persist,
    )
    .await
}
