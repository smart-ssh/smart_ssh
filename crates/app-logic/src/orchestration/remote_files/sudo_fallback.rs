//! The privileged write fallback (Spec 0020, 4.3).

use uuid::Uuid;

use ssh_manager_core::ssh::elevated::sh_command_with_data_args;
use ssh_manager_core::ssh::SshError;

use super::sudo_backup::{self, copy_to_backup_via_sudo};
use super::sudo_create::{create_via_sudo, Created};
use super::{
    backup_path_for, backup_size_mismatch, execute_privileged, hash_old_content, location,
    OldContentHash, StatRead, WriteDone, WriteStep,
};
use crate::orchestration::approval::ApprovedFileWrite;
use crate::orchestration::proposal_base::{ProposalBase, ReadTarget};
use crate::session::Session;

/// Whether `path` resolves elsewhere than reviewed, or SFTP is gone so that
/// it cannot be told ([`location::moved`]).
async fn moved(session: &Session, path: &str, reviewed: &ProposalBase) -> bool {
    let mut guard = session.lock_sftp().await;
    match guard.sftp() {
        Some(sftp) => location::moved(sftp, path, reviewed).await,
        None => reviewed.location().is_some(),
    }
}

/// Spec 0020, Abschnitt 4.3: Sudo-Rechte-Fallback, nachdem der reguläre
/// SFTP-Schreibversuch mit `SftpPermissionDenied` gescheitert ist. Das
/// Backup (falls die Datei existiert) läuft hier ebenfalls privilegiert
/// (`copy_to_backup_via_sudo`, Punkt 4) statt per SFTP-Lesen+Schreiben — ein
/// erneuter SFTP-Leseversuch würde mit derselben Rechte-Einschränkung scheitern wie
/// der ursprüngliche Schreibversuch, SFTP kennt zudem kein eigenes
/// "Kopieren".
///
/// Before the backup, the fallback reads the old file over SFTP (if readable),
/// bounded to its `stat` size, to compute the "before" hash; if it yields more
/// bytes, the whole write aborts with `SftpBackupSizeMismatch` before any
/// `sudo` command runs, and the file stays unchanged. The reviewed identity is
/// compared with that read first and again with the backup copy (hash, else
/// size and modification time) before the write; a difference returns
/// `WriteStep::BaseChanged`, removes the backup copy and replaces nothing. The
/// reviewed location is compared before the copy and again right before the
/// write ([`location::moved`]). A file reviewed as absent is not `install`ed
/// but created exclusively ([`create_via_sudo`]).
#[allow(clippy::too_many_arguments)]
pub(super) async fn write_via_sudo_fallback(
    approval: &ApprovedFileWrite,
    session: &Session,
    path: &str,
    content: &str,
    existed: bool,
    old_mode: Option<u32>,
    old_size: Option<u64>,
    password: &secrecy::SecretString,
    stat: StatRead,
    reviewed: &ProposalBase,
) -> Result<WriteStep, SshError> {
    // The commands below carry the paths as octal digits (see
    // `sh_command_with_data_args`), which every login shell reads the same
    // way; only a NUL byte cannot be passed on.
    if path.contains('\0') {
        return Err(SshError::ChannelError(
            "Der Pfad enthält ein NUL-Zeichen; erhöhtes Schreiben ist dafür nicht möglich".into(),
        ));
    }
    let backup_path = if existed {
        Some(backup_path_for(path))
    } else {
        None
    };

    // "Before" hash: only when the old content is readable over SFTP (e.g. a
    // 0644 root file); `None` when the read is denied or fails. A file larger
    // than its `stat` size aborts before `cp`; the copy itself is bounded by
    // `old_size` as well, for files that are unreadable here or grow later.
    let mut sha256_before = None;
    if existed {
        let mut guard = session.lock_sftp().await;
        if let Some(sftp) = guard.sftp() {
            match hash_old_content(sftp, path, old_size.unwrap_or(0)).await {
                OldContentHash::Hash(hash) => sha256_before = Some(hash),
                OldContentHash::Unreadable => {}
                OldContentHash::Exceeded => {
                    return Err(backup_size_mismatch(path));
                }
            }
        }
    }

    // Issue #2110: what could be read so far is compared with the reviewed
    // content before anything is copied or installed.
    fn read(existed: bool, sha256: Option<&str>, (size, modified): StatRead) -> ReadTarget<'_> {
        ReadTarget {
            existed,
            sha256,
            size,
            modified,
        }
    }
    if reviewed.differs_from_read(&read(existed, sha256_before.as_deref(), stat)) {
        return Ok(WriteStep::BaseChanged);
    }

    // Issue #2110: checked before each step that writes.
    if moved(session, path, reviewed).await {
        return Ok(WriteStep::BaseChanged);
    }

    if let Some(backup) = &backup_path {
        copy_to_backup_via_sudo(approval, session, path, backup, old_size, password).await?;
        // The copy is the last look at the old content, taken by root: its
        // hash (where SFTP can read it) and its `stat` (`cp -p` keeps size and
        // modification time) are compared with the reviewed identity right
        // before `install`. A reviewed hash that the copy cannot confirm stops
        // the write; without one, the copy's size and modification time must
        // match the reviewed ones, so a root-only file that changed after
        // the write flow's `stat` is caught too. A copy that reports no
        // modification time although the reviewed file had one is refused;
        // when neither side has one, only the sizes are compared.
        let (copy_hash, copy_stat) = {
            let mut guard = session.lock_sftp().await;
            match guard.sftp() {
                Some(sftp) => {
                    let hash = match hash_old_content(sftp, backup, old_size.unwrap_or(0)).await {
                        OldContentHash::Hash(hash) => Some(hash),
                        OldContentHash::Unreadable | OldContentHash::Exceeded => None,
                    };
                    let copy_stat: StatRead = match sftp.stat(backup).await {
                        Ok(entry) => (entry.size_reported.then_some(entry.size), entry.modified),
                        Err(_) => (None, None),
                    };
                    (hash, copy_stat)
                }
                None => (None, (None, None)),
            }
        };
        if reviewed.differs_from_read(&read(existed, copy_hash.as_deref(), copy_stat)) {
            // Nothing is replaced: best effort to drop the copy just made.
            let _ = sudo_backup::remove_via_sudo(approval, session, backup, password).await;
            return Ok(WriteStep::BaseChanged);
        }
    }

    // `install -m` statt `mv`, um Rechte/Eigentümer des Ziels in einem
    // Schritt korrekt zu setzen, statt sie vom Temp-File zu erben (Spec
    // 0020, Abschnitt 4.3, Punkt 3) — Default 0o644 für eine neue Datei
    // ohne bekannten alten Modus.
    let mode = old_mode.unwrap_or(0o644) & 0o7777;

    // Temp-Datei im Home-Verzeichnis des Login-Users über SFTP schreiben —
    // relativer Pfad (kein führender `/`), SFTP-Server lösen relative
    // Pfade konventionell relativ zum Home-Verzeichnis auf.
    let temp_name = format!(".smartssh-tmp-{}", Uuid::new_v4());
    {
        let mut guard = session.lock_sftp().await;
        let sftp = guard.sftp_or_err()?;
        sftp.write_file(&temp_name, content.as_bytes())
            .await
            .map_err(|e| {
                SshError::ChannelError(format!("Temp-Datei konnte nicht angelegt werden: {e}"))
            })?;
    }

    // The last look before the target is written.
    let install_result = if moved(session, path, reviewed).await {
        Ok(false)
    } else if let Some(target) = reviewed.create_target(path) {
        create_via_sudo(approval, session, &temp_name, target, password)
            .await
            .map(|created| matches!(created, Created::Done))
    } else {
        let install_cmd = sh_command_with_data_args(
            &format!("sudo -S install -m {mode:o} -- \"$1\" \"$2\""),
            &[&temp_name, path],
        );
        execute_privileged(approval, session, &install_cmd, password)
            .await
            .map(|()| true)
    };

    // Temp-Datei aufräumen, unabhängig vom Ergebnis des Schreibens.
    {
        let mut guard = session.lock_sftp().await;
        if let Some(sftp) = guard.sftp() {
            let _ = sftp.remove(&temp_name).await;
        }
    }

    if !install_result? {
        if let Some(backup) = &backup_path {
            let _ = sudo_backup::remove_via_sudo(approval, session, backup, password).await;
        }
        return Ok(WriteStep::BaseChanged);
    }
    Ok(WriteStep::Written(WriteDone {
        backup_path,
        sha256_before,
        bytes_before: old_size,
    }))
}
