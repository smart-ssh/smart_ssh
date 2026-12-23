//! Import of an encrypted backup that replaces the local data (Spec 0109,
//! I1–I9, U1–U7).
//!
//! Flow: [`start_import`] opens and validates the whole file in memory without
//! touching local data (I1). With empty local data and no changed security
//! setting it imports at once (I2); otherwise it returns a [`PendingImport`]
//! with both sets of counts and the security changes (I3, I3a), and
//! only [`PendingImport::confirm`] changes anything (I4, I5).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use base64::Engine;
use persistence_sqlite::{DatabaseSnapshot, ImportPlan, SecuritySettingRow, SqliteBackupStore};
use ssh_manager_core::backup::{open, BackupSecret, MAX_FILE_BYTES};

use super::security_diff::{security_changes, SecurityChange};
use super::validate::validate;
use super::{export_backup, BackupOpError, HostKeyRow, Snapshot, SnapshotCounts, KNOWN_SECTIONS};
use crate::host_key_store::DatabaseHostKeyStore;
use crate::security_settings::RISK_CLASSIFIER_PROVIDER_KEY;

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
    /// The local data is not empty now. For display only: the confirmed import
    /// decides again on the data it finds then (I4).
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
    /// The host keys could not be stored right after the commit; the
    /// next start completes it (I5).
    pub host_keys_pending: bool,
}

/// Result of [`start_import`] / [`start_import_snapshot`].
#[derive(Debug)]
pub enum ImportStart {
    /// Local data was empty and no security setting changes (I2): done.
    Imported(ImportSummary),
    /// Local data exists or a security setting changes: show the counts and
    /// the changes and ask (I3).
    NeedsConfirmation(Box<PendingImport>),
}

/// A validated file waiting for the user's confirmation. Dropping it changes
/// nothing.
pub struct PendingImport {
    snapshot: Snapshot,
    preview: ImportPreview,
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
    validate(&snapshot)?;
    Ok(snapshot)
}

/// Whether there is no server, group, rule, note or AI provider (I2).
fn is_empty(c: &SnapshotCounts) -> bool {
    c.servers == 0 && c.groups == 0 && c.rules == 0 && c.notes == 0 && c.ai_providers == 0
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
    snapshot: Snapshot,
) -> Result<ImportStart, BackupOpError> {
    validate(&snapshot)?;
    let current = Snapshot::read(ctx.store, ctx.host_keys).await?;
    let local = current.counts();
    let mut security_changes = security_changes(
        current.security_settings.as_deref(),
        snapshot.security_settings.as_deref(),
    );
    for c in &mut security_changes {
        c.provider_name = provider_name(&snapshot, c);
    }
    // The local section cannot be read (e.g. a stored value of the wrong shape)
    // while the file replaces it: nothing can be compared, so never import
    // unseen.
    let local_security_unknown =
        current.security_settings.is_none() && snapshot.security_settings.is_some();
    let preview = ImportPreview {
        local,
        file: snapshot.counts(),
        open_sessions: ctx.sessions.affected(),
        safety_backup_dir: ctx.safety_dir.to_path_buf(),
        needs_safety_backup: !is_empty(&local),
        security_changes,
    };
    let pending = PendingImport { snapshot, preview };
    // I2, narrowed (#2033): a backup must not change a security setting
    // unseen, so empty local data skips the confirmation only when none changes.
    if is_empty(&local) && pending.preview.security_changes.is_empty() && !local_security_unknown {
        return pending
            .run(ctx, false, &mut |_| false)
            .await
            .map(ImportStart::Imported);
    }
    Ok(ImportStart::NeedsConfirmation(Box::new(pending)))
}

/// The name, in the backup, of the second-opinion provider a change selects.
fn provider_name(snapshot: &Snapshot, change: &SecurityChange) -> Option<String> {
    if change.key != RISK_CLASSIFIER_PROVIDER_KEY {
        return None;
    }
    let id = change.new_value.as_ref()?.as_str()?;
    snapshot
        .ai_providers
        .iter()
        .find(|p| p.id.to_string() == id)
        .map(|p| p.display_name.clone())
}

impl PendingImport {
    /// The numbers to show before the user confirms.
    pub fn preview(&self) -> &ImportPreview {
        &self.preview
    }

    /// Whether confirming now saves the current data first: decided on the
    /// local data as it is now, not as it was at the preview (I4.1).
    pub async fn needs_safety_backup_now(
        &self,
        ctx: &ImportContext<'_>,
    ) -> Result<bool, BackupOpError> {
        let current = Snapshot::read(ctx.store, ctx.host_keys).await?;
        Ok(!is_empty(&current.counts()))
    }

    /// I4, I5: safety backup (when local data exists), then folder and
    /// import in one transaction.
    pub async fn confirm(self, ctx: &ImportContext<'_>) -> Result<ImportSummary, BackupOpError> {
        self.confirm_with(ctx, &mut |_| false).await
    }

    /// As [`Self::confirm`]; `abort_after` can fail a step inside the
    /// transaction (tests).
    pub async fn confirm_with(
        self,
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
        self,
        ctx: &ImportContext<'_>,
        keep_previous: bool,
        abort_after: &mut (dyn FnMut(&'static str) -> bool + Send),
    ) -> Result<ImportSummary, BackupOpError> {
        // Step 1: a complete backup of the current state. Any failure,
        // including a missing backup key, ends the import here.
        let safety_backup = if keep_previous {
            let path = safety_backup_path(ctx.safety_dir)?;
            export_backup(ctx.store, ctx.host_keys, &path, ctx.writer_version).await?;
            Some(path)
        } else {
            None
        };
        ctx.sessions.close_affected().await;

        // Steps 2 and 3 in one transaction.
        let host_keys_json =
            serde_json::to_string(&self.snapshot.host_keys).map_err(|_| BackupOpError::HostKeys)?;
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
            pending_host_keys: host_keys_json,
        };
        let outcome = ctx.store.apply_import_with(&plan, abort_after).await?;

        let host_keys_pending = match complete_pending_host_keys(ctx.store, ctx.host_keys).await {
            Ok(_) => false,
            Err(err) => {
                tracing::warn!(result = ?err, "host keys will be completed at the next start");
                true
            }
        };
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
            host_keys_pending,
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

/// I5: writes the host keys of a committed import into the host-key store and
/// clears the marker. Run at every start **before** any connection is allowed, and
/// right after an import. Returns whether there was something to complete.
pub async fn complete_pending_host_keys(
    store: &SqliteBackupStore,
    host_keys: &DatabaseHostKeyStore,
) -> Result<bool, BackupOpError> {
    let Some(json) = store.pending_host_keys().await? else {
        return Ok(false);
    };
    let rows: Vec<HostKeyRow> = serde_json::from_str(&json).map_err(|_| BackupOpError::HostKeys)?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let entries = rows
        .into_iter()
        .map(|r| {
            b64.decode(&r.raw_key)
                .map(|raw| (r.host, r.port, raw))
                .map_err(|_| BackupOpError::HostKeys)
        })
        .collect::<Result<Vec<_>, _>>()?;
    host_keys
        .replace_all(entries)
        .map_err(|_| BackupOpError::HostKeys)?;
    store.clear_pending_host_keys().await?;
    tracing::info!("pending host keys completed");
    Ok(true)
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
