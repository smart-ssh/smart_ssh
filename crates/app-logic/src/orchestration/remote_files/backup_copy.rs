//! Copy of a file to its backup name before an AI write (Spec 0020 §4.2.4,
//! ADR 0175): chunked, bounded, with a content check by re-reading the path.

use ssh_manager_core::ssh::{RemoteEntry, SshError};

use super::{backup_size_mismatch, hex_of_digest, OLD_CONTENT_CHUNK_BYTES};

/// Copies `path` to `backup` in chunks of [`OLD_CONTENT_CHUNK_BYTES`] and
/// returns the number of bytes copied and their SHA-256 (hex).
///
/// The copy is bounded by the size reported before it starts: a file that
/// yields more bytes (grew, endless special file) fails the copy instead of
/// filling the server's disk. If the session can keep the source open
/// ([`SftpSession::open_read`]), all chunks come from that one file. Whatever
/// the session can do, the copy ends with a check by content ([`copy_chunks`]):
/// `path` is read again and its SHA-256 must equal that of the copied bytes,
/// so a replaced or rewritten file fails the copy even when its size,
/// modification time, mode and owner are unchanged. The attribute check runs
/// after the re-read; it catches a change to a part the re-read has already
/// passed only if size or modification time change (mode or owner alone only
/// with a held handle). A change after that check and before the write is not
/// covered.
///
/// The backup is created exclusively (`create_file_exclusive_writer`): a file
/// or symlink already at `backup` fails the copy and is neither written
/// through nor removed. All chunks go through the handle of that create, never
/// through a second open by name, so a symlink swapped in at the backup name
/// afterwards cannot redirect the writes. Any read or write error after the
/// create aborts the copy; the partial backup, and only that one, is removed
/// best-effort so it is never mistaken for a complete one.
pub(super) async fn copy_to_backup(
    sftp: &mut dyn ssh_manager_core::ssh::SftpSession,
    path: &str,
    backup: &str,
) -> Result<(u64, String), SshError> {
    // Cleanup below runs only after the exclusive create succeeded, so it
    // never removes a file this call did not create (an existing file or
    // symlink at the backup name makes the create fail instead).
    let mut writer = sftp.create_file_exclusive_writer(backup).await?;
    let result = copy_chunks(sftp, writer.as_mut(), path).await;
    let result = match result {
        Ok(copied) => writer.finish().await.map(|()| copied),
        Err(e) => {
            // Release the handle before removing the file.
            let _ = writer.finish().await;
            Err(e)
        }
    };
    if result.is_err() {
        // Best effort: the original error is what the caller needs.
        let _ = sftp.remove(backup).await;
    }
    result
}

/// The source of a backup read: the file kept open by the session, or `path`
/// itself (`read_range` reopens it for every chunk).
type BackupSource = Option<Box<dyn ssh_manager_core::ssh::SftpReadHandle>>;

async fn copy_chunks(
    sftp: &mut dyn ssh_manager_core::ssh::SftpSession,
    writer: &mut dyn ssh_manager_core::ssh::ExclusiveFileWriter,
    path: &str,
) -> Result<(u64, String), SshError> {
    use sha2::{Digest, Sha256};
    let mut source: BackupSource = sftp.open_read(path).await?;
    let before = match source.as_mut() {
        Some(h) => h.fstat().await?,
        None => sftp.stat(path).await?,
    };
    let size = before.size;
    let mut hasher = Sha256::new();
    let mut offset: u64 = 0;
    while let Some(chunk) = next_backup_chunk(sftp, source.as_mut(), path, size, offset).await? {
        hasher.update(&chunk);
        writer.write(offset, &chunk).await?;
        offset += chunk.len() as u64;
    }
    let copied = hex_of_digest(hasher.finalize().as_slice());
    // The re-read by content comes first and the attribute check after it, so
    // a change to a part that the re-read has already passed is still caught
    // if it alters size or mtime (mode or owner only with a held handle). The
    // attribute check also catches a change that restores the content again.
    // A permission error in the re-read or the attribute check must not start the sudo fallback (only
    // `SftpPermissionDenied` does): the file could be read, so the check
    // cannot be verified and the write is refused instead.
    let unverified = |e: SshError| match e {
        SshError::SftpPermissionDenied(_) => SshError::SftpBackupChanged(format!(
            "'{path}' could not be checked after it was backed up; backup aborted"
        )),
        other => other,
    };
    let reread = reread_hash(sftp, path, size).await.map_err(unverified)?;
    let changed = || {
        SshError::SftpBackupChanged(format!(
            "'{path}' changed while it was being backed up; backup aborted"
        ))
    };
    // A detected content mismatch wins over any error of the attribute check.
    if reread != copied {
        return Err(changed());
    }
    let unchanged = match source.as_mut() {
        Some(h) => {
            let after = h.fstat().await.map_err(unverified)?;
            let at_path = sftp.stat(path).await.map_err(unverified)?;
            same_attributes(&before, &after) && same_attributes(&before, &at_path)
        }
        None => {
            let after = sftp.stat(path).await.map_err(unverified)?;
            after.size == before.size && after.modified == before.modified
        }
    };
    if !unchanged {
        return Err(changed());
    }
    Ok((offset, copied))
}

/// Reads `path` again by path with the same bound as the copy and returns the
/// SHA-256 (hex) of what it yields now.
async fn reread_hash(
    sftp: &mut dyn ssh_manager_core::ssh::SftpSession,
    path: &str,
    size: u64,
) -> Result<String, SshError> {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    let mut offset: u64 = 0;
    while let Some(chunk) = next_backup_chunk(sftp, None, path, size, offset).await? {
        hasher.update(&chunk);
        offset += chunk.len() as u64;
    }
    Ok(hex_of_digest(hasher.finalize().as_slice()))
}

/// The next chunk of the file at `offset`, bounded by `size`; `None` at the
/// end. Once `size` bytes are read, one probe byte checks that nothing more
/// follows (it is not the size reported, a special file such as one under
/// /proc, or a file that is still growing): that fails with
/// [`SshError::SftpBackupSizeMismatch`]. A file that shrank ends early. Reads
/// from `handle` if given, else from `path`.
async fn next_backup_chunk(
    sftp: &mut dyn ssh_manager_core::ssh::SftpSession,
    handle: Option<&mut Box<dyn ssh_manager_core::ssh::SftpReadHandle>>,
    path: &str,
    size: u64,
    offset: u64,
) -> Result<Option<Vec<u8>>, SshError> {
    let remaining = size.saturating_sub(offset);
    let want = if remaining == 0 {
        1
    } else {
        usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(OLD_CONTENT_CHUNK_BYTES)
    };
    let chunk = match handle {
        Some(h) => h.read_range(offset, want).await?,
        None => sftp.read_range(path, offset, want).await?,
    };
    if remaining == 0 && !chunk.is_empty() {
        return Err(backup_size_mismatch(path));
    }
    Ok(if chunk.is_empty() { None } else { Some(chunk) })
}

/// Whether two attribute sets can be the same unchanged file: size,
/// modification time, permissions and owner.
fn same_attributes(a: &RemoteEntry, b: &RemoteEntry) -> bool {
    a.size == b.size
        && a.modified == b.modified
        && a.permissions == b.permissions
        && a.uid == b.uid
        && a.gid == b.gid
}
