//! The input and the result of the import transaction.

use super::DatabaseSnapshot;

/// What an import writes (Spec 0109, I4, I5). The content is already
/// validated by the caller.
pub struct ImportPlan {
    /// The content to import, with the IDs from the file.
    pub data: DatabaseSnapshot,
    /// Base name of the "Previous data" folder (the store appends ` (2)`,
    /// ` (3)` … when a top-level folder of that name exists); `None` when the
    /// local data is empty (I2) and nothing has to be kept.
    pub archive_folder: Option<String>,
    /// Timestamp (RFC 3339) for the rows created for the archive.
    pub now: String,
    /// JSON of the host keys to write after the commit (I5).
    pub pending_host_keys: String,
}

/// Counts of what the archive step moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ArchiveCounts {
    pub servers: usize,
    pub groups: usize,
}

/// What the archive step reports back.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArchiveOutcome {
    pub counts: ArchiveCounts,
    /// The folder name actually used.
    pub folder_name: Option<String>,
}
