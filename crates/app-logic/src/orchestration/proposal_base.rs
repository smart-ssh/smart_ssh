//! Issue #2110: the base an approved write or note update was proposed
//! against.
//!
//! A confirmation may wait for days (issue #2044), so the target can change
//! between the preview the user saw and the approval. The identity of the
//! target is taken when the proposal is made and travels with the decision
//! ([`EvaluatedOutgoing`](super::outgoing::EvaluatedOutgoing)); right before
//! the write it is read again. A difference refuses the write, it never
//! approves anything: the user (or the AI) has to propose again.

use chrono::{DateTime, Utc};
use ssh_manager_core::profiles::{AiAction, NoteTarget, ProfileStore};

use crate::session::Session;

/// Error code of the refusal; the frontend shows the translated text.
pub(crate) use crate::error::{ACTION_BASE_CHANGED_FILE, ACTION_BASE_CHANGED_NOTE};

/// A file as `stat` and, where it could be read, its content identified it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    /// `None` when the server reported no size.
    pub(crate) size: Option<u64>,
    pub(crate) modified: Option<DateTime<Utc>>,
    /// SHA-256 (hex) of the content; `None` where it is not readable (e.g. a
    /// root-only file over SFTP) or larger than the preview cap.
    pub(crate) sha256: Option<String>,
}

impl FileIdentity {
    /// Compares two readings of the same path: by content hash when both have
    /// one (a touched but identical file is unchanged), otherwise by size and
    /// modification time; [`BaseCheck::NotVerifiable`] when neither pair is
    /// known.
    pub(crate) fn compare(&self, now: &Self) -> BaseCheck {
        if let (Some(before), Some(after)) = (&self.sha256, &now.sha256) {
            return if before == after {
                BaseCheck::Unchanged
            } else {
                BaseCheck::Changed
            };
        }
        match (self.size, now.size) {
            (Some(before), Some(after)) => {
                if before == after && self.modified == now.modified {
                    BaseCheck::Unchanged
                } else {
                    BaseCheck::Changed
                }
            }
            _ => BaseCheck::NotVerifiable,
        }
    }
}

/// What the user reviewed, as far as it could be read when it was proposed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum ProposalBase {
    /// Nothing was read (no preview, the target was not readable, or the
    /// action is not a write): the write is not checked, as before #2110.
    #[default]
    Unknown,
    /// The file did not exist.
    FileAbsent,
    /// The file as `stat` and, where readable, its content hash reported it.
    File(FileIdentity),
    /// The note the update was proposed for: the resolved target and the
    /// SHA-256 of its content.
    Note { target: NoteTarget, sha256: String },
}

impl ProposalBase {
    /// Whether the file the write path just read (`existed`, and the hash of
    /// the bytes it backed up or hashed, where it could read them) differs
    /// from what the user reviewed. A hash that is missing on either side is
    /// no difference here; only the earlier `stat`/size comparison covers that
    /// case, so a change between that comparison and this read stays open.
    pub(crate) fn differs_from_read_content(
        &self,
        existed: bool,
        sha256_before: Option<&str>,
    ) -> bool {
        match self {
            Self::FileAbsent => existed,
            Self::File(reviewed) => {
                !existed
                    || matches!(
                        (&reviewed.sha256, sha256_before),
                        (Some(reviewed), Some(read)) if reviewed != read
                    )
            }
            Self::Unknown | Self::Note { .. } => false,
        }
    }
}

/// Result of comparing a [`ProposalBase`] with the target right before the
/// write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BaseCheck {
    /// The target still is what the user reviewed.
    Unchanged,
    /// The proposal had no base (nothing was readable when it was made), or
    /// neither a hash nor a size is known on both sides: the write proceeds as
    /// it did before #2110 and a file write's ledger entry says it was not
    /// verified.
    NotVerifiable,
    /// The target differs from what the user reviewed: do not write.
    Changed,
}

impl BaseCheck {
    /// Whether a file write's ledger entry may claim that the base was verified.
    pub(crate) fn verified(self) -> bool {
        self == Self::Unchanged
    }
}

/// The text of the refusal, for the UI and the AI. It says nothing was
/// written and what to do, and names no content.
pub(crate) const BASE_CHANGED_FILE_MESSAGE: &str = "The file changed since you reviewed it, so it was not written. Please review it again and ask for a fresh proposal.";
/// Like [`BASE_CHANGED_FILE_MESSAGE`] for a note.
pub(crate) const BASE_CHANGED_NOTE_MESSAGE: &str = "The note changed since you reviewed it, so it was not updated. Please review it again and ask for a fresh proposal.";

/// The file or note an approved write would replace, as the user is about to
/// see it (issue #2110); [`ProposalBase::Unknown`] for any other action.
pub(crate) async fn base_for_action(
    session: &Session,
    profile_store: &dyn ProfileStore,
    action: &AiAction,
) -> ProposalBase {
    match action {
        AiAction::WriteRemoteFile { path, .. } => {
            super::remote_files::base_check::read_file_base(session, path).await
        }
        AiAction::ProposeNoteUpdate { target, .. } => {
            super::notes::read_note_base(*target, session, profile_store).await
        }
        _ => ProposalBase::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_only_an_unchanged_base_counts_as_verified() {
        assert!(BaseCheck::Unchanged.verified());
        assert!(!BaseCheck::NotVerifiable.verified());
        assert!(!BaseCheck::Changed.verified());
    }

    fn identity(size: Option<u64>, sha: Option<&str>) -> FileIdentity {
        FileIdentity {
            size,
            modified: None,
            sha256: sha.map(str::to_string),
        }
    }

    #[test]
    fn test_hash_decides_when_both_sides_have_one() {
        let before = identity(Some(3), Some("aa"));
        assert_eq!(
            before.compare(&identity(Some(3), Some("aa"))),
            BaseCheck::Unchanged
        );
        assert_eq!(
            before.compare(&identity(Some(3), Some("bb"))),
            BaseCheck::Changed
        );
    }

    #[test]
    fn test_unreadable_content_falls_back_to_size_and_modification_time() {
        let before = identity(Some(3), None);
        assert_eq!(
            before.compare(&identity(Some(3), None)),
            BaseCheck::Unchanged
        );
        assert_eq!(before.compare(&identity(Some(4), None)), BaseCheck::Changed);
        let mut touched = identity(Some(3), None);
        touched.modified = Some(chrono::DateTime::UNIX_EPOCH);
        assert_eq!(before.compare(&touched), BaseCheck::Changed);
    }

    #[test]
    fn test_read_content_is_compared_with_the_reviewed_one() {
        let file = ProposalBase::File(identity(Some(3), Some("aa")));
        assert!(!file.differs_from_read_content(true, Some("aa")));
        assert!(file.differs_from_read_content(true, Some("bb")));
        // The file is gone, or its content was not readable: nothing to compare.
        assert!(file.differs_from_read_content(false, None));
        assert!(!file.differs_from_read_content(true, None));
        assert!(!ProposalBase::File(identity(Some(3), None))
            .differs_from_read_content(true, Some("bb")));
        assert!(ProposalBase::FileAbsent.differs_from_read_content(true, None));
        assert!(!ProposalBase::FileAbsent.differs_from_read_content(false, None));
        assert!(!ProposalBase::Unknown.differs_from_read_content(true, Some("bb")));
    }

    #[test]
    fn test_nothing_comparable_is_not_a_refusal() {
        let unknown = identity(None, None);
        assert_eq!(
            unknown.compare(&identity(Some(3), Some("aa"))),
            BaseCheck::NotVerifiable
        );
        assert!(!BaseCheck::NotVerifiable.verified());
    }
}
