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

/// What the sudo path read of the target, from a hash and a `stat` reading.
fn read(existed: bool, sha256: Option<&str>, (size, modified): StatRead) -> ReadTarget<'_> {
    ReadTarget {
        existed,
        sha256,
        size,
        modified,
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
/// but created exclusively ([`create_via_sudo`]) under the approved name below
/// the resolved folders ([`location::resolve_folders`]), and only if that path
/// is the reviewed location, where one was recorded. The temp file with the new
/// content is uploaded before the privileged copy.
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
    if reviewed.differs_from_read(&read(existed, sha256_before.as_deref(), stat)) {
        return Ok(WriteStep::BaseChanged);
    }

    // Temp-Datei im Home-Verzeichnis des Login-Users über SFTP schreiben —
    // relativer Pfad (kein führender `/`), SFTP-Server lösen relative
    // Pfade konventionell relativ zum Home-Verzeichnis auf. Before the backup
    // copy, so the upload does not sit between the last comparison of the old
    // content and the write.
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

    let target = SudoTarget {
        path,
        temp_name: &temp_name,
        backup: backup_path.as_deref(),
        old_mode,
        old_size,
        reviewed,
    };
    let placed = back_up_and_place(approval, session, &target, password).await;

    // Temp-Datei aufräumen, unabhängig vom Ergebnis des Schreibens.
    {
        let mut guard = session.lock_sftp().await;
        if let Some(sftp) = guard.sftp() {
            let _ = sftp.remove(&temp_name).await;
        }
    }

    Ok(match placed? {
        Placed::Written => WriteStep::Written(WriteDone {
            backup_path,
            sha256_before,
            bytes_before: old_size,
        }),
        Placed::BaseChanged => WriteStep::BaseChanged,
    })
}

/// The paths and facts of one privileged write, for [`back_up_and_place`].
struct SudoTarget<'a> {
    path: &'a str,
    temp_name: &'a str,
    /// `Some` exactly when the target existed.
    backup: Option<&'a str>,
    old_mode: Option<u32>,
    old_size: Option<u64>,
    reviewed: &'a ProposalBase,
}

/// How [`back_up_and_place`] ended without an error.
enum Placed {
    Written,
    /// The target is not what was reviewed: nothing was replaced or created,
    /// and a backup made on the way is removed.
    BaseChanged,
}

/// The privileged steps: backup copy, comparison of the copy with the reviewed
/// identity, then the write of the temp file to the target.
async fn back_up_and_place(
    approval: &ApprovedFileWrite,
    session: &Session,
    target: &SudoTarget<'_>,
    password: &secrecy::SecretString,
) -> Result<Placed, SshError> {
    let &SudoTarget {
        path,
        temp_name,
        backup: backup_path,
        old_mode,
        old_size,
        reviewed,
    } = target;

    // Issue #2110: checked before each step that writes.
    if moved(session, path, reviewed).await {
        return Ok(Placed::BaseChanged);
    }

    if let Some(backup) = backup_path {
        copy_to_backup_via_sudo(approval, session, path, backup, old_size, password).await?;
        // The copy is the last look at the old content, taken by root: its
        // hash (where SFTP can read it) and its `stat` (`cp -p` keeps size and
        // modification time) are compared with the reviewed identity right
        // before `install`. A reviewed hash that the copy cannot confirm stops
        // the write; without one, the copy's size and modification time must
        // match the reviewed ones, so a root-only file that changed after
        // the write flow's `stat` is caught too. A copy that reports no
        // modification time although the reviewed file had one is refused, as
        // is one that reports no size; when neither side has a modification
        // time, only the sizes are compared.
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
        if reviewed.differs_from_read(&read(true, copy_hash.as_deref(), copy_stat)) {
            remove_unused_sudo_backup(approval, session, Some(backup), password).await;
            return Ok(Placed::BaseChanged);
        }
    }

    // `install -m` statt `mv`, um Rechte/Eigentümer des Ziels in einem
    // Schritt korrekt zu setzen, statt sie vom Temp-File zu erben (Spec
    // 0020, Abschnitt 4.3, Punkt 3) — Default 0o644 für eine neue Datei
    // ohne bekannten alten Modus.
    let mode = old_mode.unwrap_or(0o644) & 0o7777;

    // The last look before the target is written.
    let placed = if moved(session, path, reviewed).await {
        Placed::BaseChanged
    } else if matches!(reviewed, ProposalBase::FileAbsent { .. }) {
        // Root never creates under another name than the approved one: only
        // the folders are resolved, never the name itself.
        let folders_resolved = {
            let mut guard = session.lock_sftp().await;
            match guard.sftp() {
                Some(sftp) => location::resolve_folders(sftp, path).await,
                None => None,
            }
        };
        // This is the path root gets, so with a reviewed location it has to
        // be that location; a failed lookup or a link reviewed at the name
        // differs too. Only without one are unresolvable folders left to root.
        match reviewed.location() {
            Some(before) if folders_resolved.as_deref() != Some(before) => Placed::BaseChanged,
            _ => {
                let create_at = folders_resolved.as_deref().unwrap_or(path);
                match create_via_sudo(approval, session, temp_name, create_at, password).await? {
                    Created::Done => Placed::Written,
                    Created::Taken => Placed::BaseChanged,
                }
            }
        }
    } else {
        let install_cmd = sh_command_with_data_args(
            &format!("sudo -S install -m {mode:o} -- \"$1\" \"$2\""),
            &[temp_name, path],
        );
        execute_privileged(approval, session, &install_cmd, password).await?;
        Placed::Written
    };

    if matches!(placed, Placed::BaseChanged) {
        remove_unused_sudo_backup(approval, session, backup_path, password).await;
    }
    Ok(placed)
}

/// Nothing is replaced, so a backup just made is not needed; best effort, the
/// refusal is what matters.
async fn remove_unused_sudo_backup(
    approval: &ApprovedFileWrite,
    session: &Session,
    backup: Option<&str>,
    password: &secrecy::SecretString,
) {
    if let Some(backup) = backup {
        let _ = sudo_backup::remove_via_sudo(approval, session, backup, password).await;
    }
}
