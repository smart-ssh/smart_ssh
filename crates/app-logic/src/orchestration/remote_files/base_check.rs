//! Issue #2110: reading the identity of a write target, once when the write is
//! proposed and again right before an approved write.

use ssh_manager_core::ssh::SshError;

use super::{ensure_sftp_open, hash_old_content, OldContentHash, Session, MAX_PREVIEW_FILE_BYTES};
use crate::orchestration::proposal_base::{BaseCheck, FileIdentity, ProposalBase};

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
    let entry = match sftp.stat(path).await {
        Ok(entry) => entry,
        Err(SshError::SftpNoSuchFile(_)) => return ProposalBase::FileAbsent,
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
    match (reviewed, read_file_base(session, path).await) {
        (_, ProposalBase::Unknown) => BaseCheck::NotVerifiable,
        (ProposalBase::FileAbsent, ProposalBase::FileAbsent) => BaseCheck::Unchanged,
        (ProposalBase::File(before), ProposalBase::File(now)) => before.compare(&now),
        // Created, deleted or no longer a file since the review.
        _ => BaseCheck::Changed,
    }
}
