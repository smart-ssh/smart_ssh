//! Issue #2110: the base an approved write or note update was proposed
//! against.
//!
//! A confirmation may wait for days (issue #2044), so the target can change
//! between the preview the user saw and the approval. The identity of the
//! target (for a file also the location its path resolves to) is taken when the proposal is made and travels with the decision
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
    /// Where the path resolved to; `None` where that cannot be told.
    pub(crate) location: Option<String>,
}

impl FileIdentity {
    /// Compares two readings of the same path. When the reviewed one has a
    /// content hash, only a hash can confirm it: a re-read without one (the
    /// content is no longer readable, or larger than the preview cap) is a
    /// change, never a fallback to size and modification time. Without a
    /// reviewed hash, size and modification time decide;
    /// [`BaseCheck::NotVerifiable`] when the server reported no size.
    pub(crate) fn compare(&self, now: &Self) -> BaseCheck {
        if let Some(before) = &self.sha256 {
            return match &now.sha256 {
                Some(after) if before == after => BaseCheck::Unchanged,
                _ => BaseCheck::Changed,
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

/// What the write flow itself read of the target right before it replaces it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ReadTarget<'a> {
    pub(crate) existed: bool,
    /// SHA-256 (hex) of the bytes the flow read or copied, where it could.
    pub(crate) sha256: Option<&'a str>,
    /// Size and modification time of the file as `stat` reported them.
    pub(crate) size: Option<u64>,
    pub(crate) modified: Option<DateTime<Utc>>,
}

/// What the user reviewed, as far as it could be read when it was proposed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum ProposalBase {
    /// Nothing was read when the action was proposed (SFTP unavailable, or
    /// `stat` failed), or the action carries no base. A file write with this
    /// base is not checked, as before #2110; a note update with it is refused.
    #[default]
    Unknown,
    /// The file did not exist.
    FileAbsent {
        /// Where the path resolved to, as for [`FileIdentity::location`].
        location: Option<String>,
    },
    /// The file as `stat` and, where readable, its content hash reported it.
    File(FileIdentity),
    /// The note the update was proposed for: the resolved target and the
    /// SHA-256 of its content.
    Note { target: NoteTarget, sha256: String },
}

impl ProposalBase {
    /// Where a file write's path resolved to when it was reviewed.
    pub(crate) fn location(&self) -> Option<&str> {
        match self {
            Self::FileAbsent { location } => location.as_deref(),
            Self::File(file) => file.location.as_deref(),
            Self::Unknown | Self::Note { .. } => None,
        }
    }

    /// The name SFTP creates exclusively when the reviewed file did not exist:
    /// the reviewed location, else `path`. The sudo path keeps the approved
    /// name instead (Spec 0020, 4.3).
    pub(crate) fn create_target<'a>(&'a self, path: &'a str) -> Option<&'a str> {
        match self {
            Self::FileAbsent { location } => Some(location.as_deref().unwrap_or(path)),
            _ => None,
        }
    }

    /// Whether the file the write path just read differs from what the user
    /// reviewed. A reviewed hash needs a hash of the bytes just read (none is
    /// a difference); without a reviewed hash the `stat` size and modification
    /// time are compared. The target-without-size case cannot be compared and
    /// is not a difference (see [`BaseCheck::NotVerifiable`]).
    pub(crate) fn differs_from_read(&self, read: &ReadTarget<'_>) -> bool {
        match self {
            Self::FileAbsent { .. } => read.existed,
            Self::File(reviewed) => {
                if !read.existed {
                    return true;
                }
                if let Some(before) = &reviewed.sha256 {
                    return read.sha256 != Some(before.as_str());
                }
                match (reviewed.size, read.size) {
                    (Some(before), Some(now)) => {
                        before != now || reviewed.modified != read.modified
                    }
                    (Some(_), None) => true,
                    (None, _) => false,
                }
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
    /// neither a hash nor a size is known on both sides, or the content
    /// matches but no location was recorded at the proposal: the write proceeds
    /// and a file write's ledger entry says it was not verified.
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
            location: None,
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
    fn test_reviewed_hash_is_never_confirmed_by_size_and_modification_time() {
        let before = identity(Some(3), Some("aa"));
        assert_eq!(before.compare(&identity(Some(3), None)), BaseCheck::Changed);
        assert_eq!(before.compare(&identity(None, None)), BaseCheck::Changed);
    }

    #[test]
    fn test_without_a_reviewed_hash_size_and_modification_time_decide() {
        let before = identity(Some(3), None);
        assert_eq!(
            before.compare(&identity(Some(3), None)),
            BaseCheck::Unchanged
        );
        assert_eq!(
            before.compare(&identity(Some(3), Some("aa"))),
            BaseCheck::Unchanged
        );
        assert_eq!(before.compare(&identity(Some(4), None)), BaseCheck::Changed);
        let mut touched = identity(Some(3), None);
        touched.modified = Some(chrono::DateTime::UNIX_EPOCH);
        assert_eq!(before.compare(&touched), BaseCheck::Changed);
    }

    fn read<'a>(existed: bool, sha: Option<&'a str>, size: Option<u64>) -> ReadTarget<'a> {
        ReadTarget {
            existed,
            sha256: sha,
            size,
            modified: None,
        }
    }

    #[test]
    fn test_read_content_is_compared_with_the_reviewed_one() {
        let file = ProposalBase::File(identity(Some(3), Some("aa")));
        assert!(!file.differs_from_read(&read(true, Some("aa"), Some(3))));
        assert!(file.differs_from_read(&read(true, Some("bb"), Some(3))));
        assert!(file.differs_from_read(&read(false, None, None)));
        // A reviewed hash is not confirmed by a read without one.
        assert!(file.differs_from_read(&read(true, None, Some(3))));
        assert!(
            ProposalBase::FileAbsent { location: None }.differs_from_read(&read(true, None, None))
        );
        assert!(!ProposalBase::FileAbsent { location: None }
            .differs_from_read(&read(false, None, None)));
        assert!(!ProposalBase::Unknown.differs_from_read(&read(true, Some("bb"), Some(3))));
    }

    #[test]
    fn test_read_stat_is_compared_when_nothing_was_hashed_at_review() {
        let file = ProposalBase::File(identity(Some(3), None));
        assert!(!file.differs_from_read(&read(true, None, Some(3))));
        assert!(file.differs_from_read(&read(true, None, Some(4))));
        assert!(file.differs_from_read(&read(true, None, None)));
        let mut touched = read(true, None, Some(3));
        touched.modified = Some(chrono::DateTime::UNIX_EPOCH);
        assert!(file.differs_from_read(&touched));
        // The server reported no size at review: nothing to compare.
        let unsized_file = ProposalBase::File(identity(None, None));
        assert!(!unsized_file.differs_from_read(&read(true, None, Some(9))));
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
