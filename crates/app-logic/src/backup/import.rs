//! Import of an encrypted backup that replaces the local data (Spec 0109,
//! I1–I9, U1–U7).
//!
//! Flow: [`start_import`] opens and validates the whole file in memory without
//! touching local data (I1). With empty local data, no changed security
//! setting and readable local settings it imports at once (I2); otherwise it returns a [`PendingImport`]
//! with both sets of counts and the security changes (I3, I3a), and
//! only [`PendingImport::confirm`] changes anything (I4, I5).
//!
//! What the user saw is what gets imported: the transaction re-reads the local
//! data and refuses the import ([`BackupOpError::Conflict`]) when it is no
//! longer empty where no safety backup is written, when it differs from what
//! the safety backup holds, or when the stored security settings are no longer
//! the ones the preview compared with. Data that exists at the confirmation
//! is saved in the safety backup and moved into a "Previous data" folder.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use base64::Engine;
use persistence_sqlite::{DatabaseSnapshot, ImportPlan, SecuritySettingRow, SqliteBackupStore};
use ssh_manager_core::backup::{open, BackupSecret, MAX_FILE_BYTES};

use super::export::export_with_token;
use super::security_diff::{canonicalise_provider_id, security_changes, SecurityChange};
use super::snapshot::{host_key_rows, stored_settings};
use super::validate::validate;
use super::{
    BackupOpError, HostKeyRow, SecuritySettingEntry, Snapshot, SnapshotCounts, KNOWN_SECTIONS,
};
use crate::host_key_store::{records_of_entries, DatabaseHostKeyStore};

/// The open terminal sessions (I8). Closing them is the caller's job because
/// it needs the app shell (events, terminals); the import only asks.
#[async_trait]
pub trait OpenSessions: Send + Sync {
    /// Sessions that the replacement closes: all but those to the local
    /// pseudo-server.
    fn affected(&self) -> usize;
    /// Closes them. Called after the safety backup was written and before
    /// the data is replaced.
    async fn close_affected(&self);
}

/// For callers without sessions (and tests).
pub struct NoSessions;

#[async_trait]
impl OpenSessions for NoSessions {
    fn affected(&self) -> usize {
        0
    }
    async fn close_affected(&self) {}
}

#[async_trait]
impl OpenSessions for crate::session::SessionManager {
    fn affected(&self) -> usize {
        self.snapshot()
            .iter()
            .filter(|s| !s.server_id.0.is_nil())
            .count()
    }
    /// Only removes the sessions from the registry; the app shell's close
    /// path (which also disconnects) is what a command should call first.
    async fn close_affected(&self) {
        for s in self.snapshot() {
            if !s.server_id.0.is_nil() {
                self.remove(s.session_id);
            }
        }
    }
}

/// Everything an import needs from the app.
pub struct ImportContext<'a> {
    /// The database the data is read from and replaced in.
    pub store: &'a SqliteBackupStore,
    /// The trusted host keys.
    pub host_keys: &'a DatabaseHostKeyStore,
    /// The sessions the replacement closes.
    pub sessions: &'a dyn OpenSessions,
    /// Default directory of the safety backup (shown to the user first).
    pub safety_dir: &'a Path,
    /// Localized "Previous data".
    pub folder_label: &'a str,
    /// Version written into the safety backup.
    pub writer_version: &'a str,
}

/// I3: both sides' numbers, never taken from the file's header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreview {
    /// Counts of the local data that would be replaced.
    pub local: SnapshotCounts,
    /// Counts of the validated file content.
    pub file: SnapshotCounts,
    /// Sessions that would be closed.
    pub open_sessions: usize,
    /// Where the safety backup goes by default.
    pub safety_backup_dir: PathBuf,
    /// Security settings whose stored value the import changes; empty when
    /// the file has no security section (#2033).
    pub security_changes: Vec<SecurityChange>,
    /// The local security settings could not be read, so
    /// [`Self::security_changes`] lists every key the import changes or
    /// removes as possibly weaker instead of a real comparison.
    pub security_local_unreadable: bool,
    /// The local data was not empty when the preview was made. The confirmed
    /// import keeps the safety backup whenever this was promised, and also when
    /// data has appeared since (I4).
    pub needs_safety_backup: bool,
}

/// I8: what the user is told afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSummary {
    /// Counts of the imported content.
    pub counts: SnapshotCounts,
    /// The safety backup file; `None` when local data was empty.
    pub safety_backup: Option<PathBuf>,
    /// Name of the folder the previous data was moved into, if any.
    pub previous_data_folder: Option<String>,
    /// The import is committed, including the trusted host keys, but the
    /// running host-key store could not be reloaded: it refuses every host and
    /// every new trust decision until a reload succeeds or the app restarts. The user is told to restart.
    pub host_keys_reload_failed: bool,
}

/// Result of [`start_import`] / [`start_import_snapshot`].
#[derive(Debug)]
pub enum ImportStart {
    /// Local data was empty, no security setting changes and the local ones could
    /// be compared (I2): done.
    Imported(ImportSummary),
    /// Local data exists, a security setting changes or the local ones could not
    /// be compared: show the counts and the changes and ask (I3).
    NeedsConfirmation(Box<PendingImport>),
}

/// A validated file waiting for the user's confirmation. Dropping it changes
/// nothing.
pub struct PendingImport {
    snapshot: Snapshot,
    preview: ImportPreview,
    /// The local security settings as stored when the preview was made; the
    /// transaction compares them again.
    previewed_settings: Vec<SecuritySettingEntry>,
}

impl std::fmt::Debug for PendingImport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PendingImport(<redacted>)")
    }
}

/// I1 and U1–U7: reads, decrypts and validates everything in memory.
pub async fn open_backup(path: &Path, secret: BackupSecret) -> Result<Snapshot, BackupOpError> {
    // File access and decoding both block: they run on the blocking pool, not
    // on the async worker (issue #898).
    let path = path.to_path_buf();
    let snapshot = tokio::task::spawn_blocking(move || {
        let meta = std::fs::metadata(&path).map_err(|_| BackupOpError::Read)?;
        if meta.len() > MAX_FILE_BYTES as u64 {
            return Err(BackupOpError::Format(
                ssh_manager_core::backup::BackupError::LimitExceeded(
                    ssh_manager_core::backup::Limit::FileSize,
                ),
            ));
        }
        let bytes = std::fs::read(&path).map_err(|_| BackupOpError::Read)?;
        let opened = open(&bytes, &secret, KNOWN_SECTIONS)?;
        Snapshot::from_sections(&opened.sections)
    })
    .await
    .map_err(|_| BackupOpError::Read)??;
    let mut snapshot = snapshot;
    snapshot.limit_then_leave_out_unowned()?;
    validate(&snapshot)?;
    Ok(snapshot)
}

/// Whether there is no server, group, rule, note or AI provider (I2).
fn is_empty(c: &SnapshotCounts) -> bool {
    c.servers == 0 && c.groups == 0 && c.rules == 0 && c.notes == 0 && c.ai_providers == 0
}

/// [`is_empty`] on the rows read inside the import transaction.
fn db_is_empty(db: &DatabaseSnapshot) -> bool {
    db.servers.is_empty()
        && db.groups.is_empty()
        && db.rules.is_empty()
        && db.notes.is_empty()
        && db.ai_providers.is_empty()
}

/// Opens the file; imports directly into empty local data when no security
/// setting changes (and the local ones could be compared), otherwise asks.
pub async fn start_import(
    ctx: &ImportContext<'_>,
    file: &Path,
    secret: BackupSecret,
) -> Result<ImportStart, BackupOpError> {
    let result = start(ctx, file, secret).await;
    if let Err(err) = &result {
        tracing::warn!(result = ?err, "backup import rejected");
    }
    result
}

/// Like [`start_import`] for a [`Snapshot`] the caller already holds in
/// memory: validates it, then imports directly into empty local data (when no
/// security setting changes and the local ones could be compared) or returns
/// [`ImportStart::NeedsConfirmation`]. Nothing is written to disk by this
/// function itself; a rejected snapshot changes no local data.
pub async fn start_import_snapshot(
    ctx: &ImportContext<'_>,
    snapshot: Snapshot,
) -> Result<ImportStart, BackupOpError> {
    let result = start_snapshot(ctx, snapshot).await;
    if let Err(err) = &result {
        tracing::warn!(result = ?err, "backup import rejected");
    }
    result
}

/// [`start_import`] without the logging.
async fn start(
    ctx: &ImportContext<'_>,
    file: &Path,
    secret: BackupSecret,
) -> Result<ImportStart, BackupOpError> {
    let snapshot = open_backup(file, secret).await?;
    start_snapshot(ctx, snapshot).await
}

/// [`start_import_snapshot`] without the logging.
async fn start_snapshot(
    ctx: &ImportContext<'_>,
    mut snapshot: Snapshot,
) -> Result<ImportStart, BackupOpError> {
    snapshot.limit_then_leave_out_unowned()?;
    validate(&snapshot)?;
    if let Some(file) = snapshot.security_settings.as_deref_mut() {
        // The app reads the provider id as a UUID: store the one form it
        // compares in, so the shown change and the stored value agree.
        canonicalise_provider_id(file);
    }
    let (current, previewed_settings) =
        Snapshot::read_with_stored_settings(ctx.store, ctx.host_keys).await?;
    let local = current.counts();
    let diff = security_changes(
        current.security_settings.as_deref(),
        &previewed_settings,
        snapshot.security_settings.as_deref(),
        &snapshot.ai_providers,
        &current.servers.iter().map(|s| s.id).collect::<Vec<_>>(),
    );
    let preview = ImportPreview {
        local,
        file: snapshot.counts(),
        open_sessions: ctx.sessions.affected(),
        safety_backup_dir: ctx.safety_dir.to_path_buf(),
        needs_safety_backup: !is_empty(&local),
        security_changes: diff.changes,
        security_local_unreadable: diff.local_unreadable,
    };
    let pending = PendingImport {
        snapshot,
        preview,
        previewed_settings,
    };
    // I2, narrowed (#2033): a backup must not change a security setting
    // unseen, so empty local data skips the confirmation only when none changes
    // and the local ones could be compared.
    if is_empty(&local)
        && pending.preview.security_changes.is_empty()
        && !pending.preview.security_local_unreadable
    {
        return pending
            .run(ctx, false, &mut |_| false)
            .await
            .map(ImportStart::Imported);
    }
    Ok(ImportStart::NeedsConfirmation(Box::new(pending)))
}

impl PendingImport {
    /// The numbers to show before the user confirms.
    pub fn preview(&self) -> &ImportPreview {
        &self.preview
    }

    /// Whether confirming now saves the current data first (I4.1): when the
    /// preview promised a safety backup, or when local data has appeared since.
    /// A preview that promised one keeps it even if the data is gone again.
    pub async fn needs_safety_backup_now(
        &self,
        ctx: &ImportContext<'_>,
    ) -> Result<bool, BackupOpError> {
        let current = Snapshot::read(ctx.store, ctx.host_keys).await?;
        Ok(self.preview.needs_safety_backup || !is_empty(&current.counts()))
    }

    /// I4, I5: safety backup (when local data exists), then folder and
    /// import in one transaction. Borrows the import: a failure before
    /// anything was written (e.g. no backup key) leaves it to try again.
    /// Once the transaction committed the result is `Ok`; if the running
    /// host-key store could not be reloaded then,
    /// [`ImportSummary::host_keys_reload_failed`] is set.
    pub async fn confirm(&self, ctx: &ImportContext<'_>) -> Result<ImportSummary, BackupOpError> {
        self.confirm_with(ctx, &mut |_| false).await
    }

    /// As [`Self::confirm`]; `abort_after` can fail a step inside the
    /// transaction (tests).
    pub async fn confirm_with(
        &self,
        ctx: &ImportContext<'_>,
        abort_after: &mut (dyn FnMut(&'static str) -> bool + Send),
    ) -> Result<ImportSummary, BackupOpError> {
        let keep_previous = self.needs_safety_backup_now(ctx).await?;
        let result = self.run(ctx, keep_previous, abort_after).await;
        if let Err(err) = &result {
            tracing::warn!(result = ?err, "backup import failed; local data unchanged");
        }
        result
    }

    /// Writes the import; `keep_previous` adds the safety backup and moves
    /// the previous data into a folder (a confirmed import, not I2).
    async fn run(
        &self,
        ctx: &ImportContext<'_>,
        keep_previous: bool,
        abort_after: &mut (dyn FnMut(&'static str) -> bool + Send),
    ) -> Result<ImportSummary, BackupOpError> {
        // The file's host keys, decoded before anything is written.
        let host_keys = host_key_records(&self.snapshot.host_keys)?;

        // Step 1: a complete backup of the current state. Any failure,
        // including a missing backup key, ends the import here.
        let (safety_backup, backed_up) = if keep_previous {
            let path = safety_backup_path(ctx.safety_dir)?;
            let (_, token) = export_with_token(
                ctx.store,
                ctx.host_keys,
                &path,
                ctx.writer_version,
                &mut |_| {},
            )
            .await?;
            (Some(path), Some(token))
        } else {
            (None, None)
        };
        ctx.sessions.close_affected().await;

        // Steps 2 and 3 in one transaction.
        let plan = ImportPlan {
            data: self.snapshot.to_database(),
            archive_folder: keep_previous.then(|| {
                format!(
                    "{} {}",
                    ctx.folder_label,
                    chrono::Local::now().format("%Y-%m-%d")
                )
            }),
            now: chrono::Utc::now().to_rfc3339(),
            host_keys,
        };
        // The transaction re-reads the local data: where the preview said
        // "nothing to save" it must still be empty, where a safety backup was
        // written it must still hold exactly what that file holds, and the
        // security settings must still be the ones the preview compared with.
        let previewed_settings = &self.previewed_settings;
        let precondition = |current: &DatabaseSnapshot| {
            let unchanged_since_backup = match &backed_up {
                None => db_is_empty(current),
                // A store that cannot show its keys counts as changed.
                Some(token) => host_key_rows(ctx.host_keys)
                    .and_then(|keys| Snapshot::from_parts(current.clone(), keys))
                    .is_ok_and(|now| now.token() == *token),
            };
            unchanged_since_backup
                && stored_settings(current).is_ok_and(|now| now == *previewed_settings)
        };
        let outcome = ctx
            .store
            .apply_import_with(&plan, &precondition, abort_after)
            .await?;

        // The database holds the file's host keys now; the running store
        // follows without a restart. The data is committed either way, so a
        // failed reload is part of the summary, not an error.
        let host_keys_reload_failed = !reload_host_keys(ctx.host_keys).await;
        let counts = self.snapshot.counts();
        tracing::info!(
            servers = counts.servers,
            groups = counts.groups,
            rules = counts.rules,
            notes = counts.notes,
            ai_providers = counts.ai_providers,
            moved_servers = outcome.counts.servers,
            moved_groups = outcome.counts.groups,
            "backup import succeeded"
        );
        Ok(ImportSummary {
            counts,
            safety_backup,
            previous_data_folder: outcome.folder_name,
            host_keys_reload_failed,
        })
    }
}

/// File name with date and time; an existing file is never overwritten.
fn safety_backup_path(dir: &Path) -> Result<PathBuf, BackupOpError> {
    std::fs::create_dir_all(dir).map_err(|_| BackupOpError::Write)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    for n in 0u32.. {
        let name = if n == 0 {
            format!("smart-ssh-before-import-{stamp}.sshbackup")
        } else {
            format!("smart-ssh-before-import-{stamp}-{n}.sshbackup")
        };
        let path = dir.join(name);
        if !path.exists() {
            return Ok(path);
        }
    }
    Err(BackupOpError::Write)
}

/// The rows the host-key table holds after an import or change set (I5).
pub(super) fn host_key_records(
    rows: &[HostKeyRow],
) -> Result<Vec<persistence_sqlite::HostKeyRecord>, BackupOpError> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let entries = rows
        .iter()
        .map(|r| {
            b64.decode(&r.raw_key)
                .map(|raw| (r.host.clone(), r.port, raw))
                .map_err(|_| BackupOpError::HostKeys)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(records_of_entries(entries))
}

/// I5: after the commit, makes the running host-key store hold what the
/// database holds. Returns `false` when the reload failed: the store then
/// trusts no key and refuses every host and new trust decision (fail closed)
/// until a later reload succeeds or the next start loads the committed keys.
pub(super) async fn reload_host_keys(host_keys: &DatabaseHostKeyStore) -> bool {
    match host_keys.reload().await {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(result = ?err, "committed host keys not reloaded; none is trusted until restart");
            false
        }
    }
}

impl Snapshot {
    /// The database part, for [`ImportPlan`].
    pub fn to_database(&self) -> DatabaseSnapshot {
        DatabaseSnapshot {
            groups: self.groups.clone(),
            servers: self.servers.clone(),
            tags: self.tags.clone(),
            rules: self.rules.clone(),
            notes: self.notes.clone(),
            ai_providers: self.ai_providers.clone(),
            secrets: self.secrets.clone(),
            security_settings: self.security_settings.as_ref().map(|rows| {
                rows.iter()
                    .map(|r| SecuritySettingRow {
                        key: r.key.clone(),
                        // A `Value` always serialises.
                        value: r.value.to_string(),
                    })
                    .collect()
            }),
        }
    }
}
