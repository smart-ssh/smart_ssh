//! Encrypted full backup (Spec 0109, issue #664): the device-local backup key,
//! the typed snapshot, export, import and the change sets applied to the
//! data. The file format and its crypto live in `ssh_manager_core::backup`.

mod changes;
mod export;
mod import;
mod key;
mod snapshot;
#[cfg(test)]
pub(super) mod tests;
#[cfg(test)]
mod tests_delete_server;
#[cfg(test)]
mod tests_host_keys;
#[cfg(test)]
mod tests_security_settings;
mod validate;

pub use changes::{
    apply_changes, apply_changes_expecting, apply_changes_with, read_snapshot, ApplySummary,
    Change, ChangeSet,
};
pub use export::{export_backup, export_backup_with, ExportSummary};
pub use import::{
    open_backup, start_import, start_import_snapshot, ImportContext, ImportPreview, ImportStart,
    ImportSummary, NoSessions, OpenSessions, PendingImport,
};
pub use key::{BackupKey, BackupKeyStatus};
pub use snapshot::{
    HostKeyRow, SecuritySettingEntry, Snapshot, SnapshotCounts, SnapshotToken, KNOWN_SECTIONS,
};

use ssh_manager_core::backup::BackupError as FormatError;

/// Failure of a backup operation. Every text is fixed: none carries a code,
/// passphrase, key, path or server name (K8, S-7).
#[derive(Debug, PartialEq, Eq)]
pub enum BackupOpError {
    /// K2: there is no backup key yet; the first-export flow must run.
    KeyRequired,
    /// A create call on a device that already has a backup key.
    KeyAlreadyExists,
    /// K5 and the other format errors.
    Format(FormatError),
    /// The stored backup key cannot be read.
    KeyUnreadable,
    /// The database read or write of the backup failed.
    Store(persistence_sqlite::BackupStoreError),
    /// The trusted host keys could not be decoded before anything was
    /// written, or writing them in the transaction failed (nothing changed),
    /// or the running store could not reload them and is not readable until
    /// the app restarts (a snapshot would lack them).
    HostKeys,
    /// The trusted host keys could not be reloaded after an import, so an
    /// export or safety backup would lack them: nothing was read or written;
    /// restart the app first.
    HostKeysRestart,
    /// The file could not be written.
    Write,
    /// The backup file could not be read.
    Read,
    /// U5, U6: the file opened but its content is not acceptable. The text
    /// never names an entry.
    Invalid(&'static str),
    /// X4: the written file did not verify; it was removed.
    VerificationFailed,
    /// A change set carried a precondition (`SnapshotToken`) and the content
    /// read in the apply transaction no longer matches it. Nothing was
    /// written; read a fresh snapshot and compute the change set again.
    Conflict,
}

impl std::fmt::Display for BackupOpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::KeyRequired => f.write_str("there is no backup key yet; set it up first"),
            Self::KeyAlreadyExists => f.write_str("this device already has a backup key"),
            Self::Format(e) => write!(f, "{e}"),
            Self::KeyUnreadable => f.write_str("the stored backup key cannot be read"),
            Self::Store(e) => write!(f, "{e}"),
            Self::HostKeys => f.write_str("the trusted host keys could not be prepared or written, or they could not be reloaded after an import (restart the app)"),
            Self::HostKeysRestart => f.write_str("the trusted host keys could not be reloaded after an import (restart the app)"),
            Self::Write => f.write_str("the backup file could not be written"),
            Self::Read => f.write_str("the backup file could not be read"),
            Self::Invalid(what) => write!(f, "the backup content is not valid: {what}"),
            Self::VerificationFailed => {
                f.write_str("the written backup did not verify and was removed")
            }
            Self::Conflict => f.write_str(
                "the data changed since the change set was computed; nothing was applied",
            ),
        }
    }
}

impl std::error::Error for BackupOpError {}

impl From<FormatError> for BackupOpError {
    fn from(e: FormatError) -> Self {
        Self::Format(e)
    }
}

impl From<persistence_sqlite::BackupStoreError> for BackupOpError {
    fn from(e: persistence_sqlite::BackupStoreError) -> Self {
        Self::Store(e)
    }
}
