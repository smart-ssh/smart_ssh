//! Issue #2275: an existing file is replaced only once the new content is
//! complete. [`begin_replacement`] decides how a confirmed overwrite is done
//! (exchange of a temporary file, or writing into the existing file),
//! [`finish_replacement`] exchanges the files and [`preview_overwrite`] tells
//! the user beforehand.

use serde::{Deserialize, Serialize};
use ssh_manager_core::ssh::{ExclusiveFileWriter, RemoteEntry, SftpSession, SshError};
use uuid::Uuid;

use crate::error::{CommandError, CommandResult};

/// Error code: the link has no target, or the target cannot be determined.
pub const REPLACE_LINK_UNRESOLVED: &str = "SFTP_REPLACE_LINK_UNRESOLVED";
/// Error code: the link leads elsewhere than what the user confirmed.
pub const REPLACE_LINK_CHANGED: &str = "SFTP_REPLACE_LINK_CHANGED";
/// Error code: the target is a folder or a special file.
pub const REPLACE_NOT_A_FILE: &str = "SFTP_REPLACE_NOT_A_FILE";
/// Error code: only writing into the file is possible, which the confirmation
/// did not say.
pub const REPLACE_IN_PLACE_UNCONFIRMED: &str = "SFTP_REPLACE_IN_PLACE_UNCONFIRMED";
/// Error code: elevated, and the file cannot be replaced as a whole.
pub const REPLACE_ELEVATED_NOT_POSSIBLE: &str = "SFTP_REPLACE_ELEVATED_NOT_POSSIBLE";
/// Error code: the new file did not get permissions, owner and group.
pub const REPLACE_ATTRIBUTES_FAILED: &str = "SFTP_REPLACE_ATTRIBUTES_FAILED";
/// Error code: the old file is gone and the new one kept its temporary name.
/// The message ends in `: '<path>'`.
pub const REPLACE_RENAME_FAILED: &str = "SFTP_REPLACE_RENAME_FAILED";
/// Error code: the preview's probe file could not be removed. The message ends
/// in `: '<path>'`.
pub const REPLACE_TEMP_LEFT: &str = "SFTP_REPLACE_TEMP_LEFT";

/// Name prefix of the temporary file next to the target.
pub const TEMP_PREFIX: &str = ".smartssh-tmp-";

/// What the user was shown about one overwrite, and therefore agreed to. The
/// upload compares it with what it finds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmedOverwrite {
    /// The file the link at the chosen path leads to; `None` for no link.
    pub link_target: Option<String>,
    /// The content is written into the existing file, so a stopped upload can
    /// leave it incomplete.
    pub in_place: bool,
}

/// How a confirmed overwrite is done.
pub enum Replacement {
    /// Nothing is there any more: a plain exclusive create at `path`.
    Create { path: String },
    /// Into the existing regular file at `path`.
    InPlace { path: String },
    /// Into the new private file at `temp`, which [`finish_replacement`] then
    /// puts in place of `target`.
    Exchange(Box<Exchange>),
}

/// A started exchange; see [`Replacement::Exchange`].
pub struct Exchange {
    pub target: String,
    pub temp: String,
    pub writer: Box<dyn ExclusiveFileWriter>,
    /// The old file as it was when the upload started.
    original: RemoteEntry,
    /// What the user agreed to.
    confirmed: ConfirmedOverwrite,
}

/// A failed [`begin_replacement`].
#[derive(Debug)]
pub struct BeginFailure {
    pub error: Box<CommandError>,
    /// A temporary file that could not be removed.
    pub leftover: Option<String>,
    /// A request creating the temporary file went out (for the audit log).
    pub open_sent: bool,
}

impl<E: Into<CommandError>> From<E> for BeginFailure {
    fn from(error: E) -> Self {
        Self {
            error: Box::new(error.into()),
            leftover: None,
            open_sent: false,
        }
    }
}

/// A failed [`finish_replacement`].
#[derive(Debug)]
pub enum FinishFailure {
    /// The target is as before: the temporary file is to be removed.
    Discard(CommandError),
    /// The temporary file holds the only copy and stays.
    Keep(CommandError),
}

/// The regular file an upload to some path replaces.
struct Target {
    /// The path itself, or what the link there leads to.
    path: String,
    link_target: Option<String>,
    entry: RemoteEntry,
}

/// What `path` stands for: `None` if nothing is there. A link is followed to
/// its target ([`REPLACE_LINK_UNRESOLVED`] if that cannot be done); anything
/// but a regular file is [`REPLACE_NOT_A_FILE`].
async fn inspect(sftp: &mut dyn SftpSession, path: &str) -> CommandResult<Option<Target>> {
    let entry = match sftp.lstat(path).await {
        Ok(entry) => entry,
        Err(SshError::SftpNoSuchFile(_)) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let (path, link_target, entry) = if entry.is_symlink {
        let resolved = sftp
            .resolve_link_target(path)
            .await
            .map_err(|e| link_unresolved(path, &e))?;
        let entry = match sftp.lstat(&resolved).await {
            Ok(entry) => entry,
            Err(e @ SshError::SftpNoSuchFile(_)) => return Err(link_unresolved(path, &e)),
            Err(e) => return Err(e.into()),
        };
        (resolved.clone(), Some(resolved), entry)
    } else {
        (path.to_string(), None, entry)
    };
    if entry.is_dir || entry.is_symlink || entry.is_regular_file != Some(true) {
        return Err(CommandError::with_code(
            format!("Only a regular file can be replaced: {path}"),
            REPLACE_NOT_A_FILE,
        ));
    }
    Ok(Some(Target {
        path,
        link_target,
        entry,
    }))
}

fn link_unresolved(path: &str, cause: &SshError) -> CommandError {
    CommandError::with_code(
        format!("The target of the link {path} cannot be determined: {cause}"),
        REPLACE_LINK_UNRESOLVED,
    )
}

/// `Err` if an upload would never replace what is at `path` (a link without a
/// determinable target, a folder, a special file). Changes nothing.
pub async fn check_replaceable(sftp: &mut dyn SftpSession, path: &str) -> CommandResult<()> {
    inspect(sftp, path).await.map(drop)
}

/// [`inspect`], refused if a link leads elsewhere than `confirmed`.
async fn inspect_confirmed(
    sftp: &mut dyn SftpSession,
    path: &str,
    confirmed: &ConfirmedOverwrite,
) -> CommandResult<Option<Target>> {
    let target = inspect(sftp, path).await?;
    let link_target = target.as_ref().and_then(|t| t.link_target.as_deref());
    if link_target != confirmed.link_target.as_deref() {
        return Err(CommandError::with_code(
            format!("The link at {path} no longer leads to the confirmed file"),
            REPLACE_LINK_CHANGED,
        ));
    }
    Ok(target)
}

/// `name` in the folder of `path`.
fn sibling(path: &str, name: &str) -> String {
    // Paths of the local pseudo-server on Windows also use backslashes.
    let backslash = cfg!(windows) && !path.starts_with('/');
    match path.rfind(|c| c == '/' || (backslash && c == '\\')) {
        Some(end) => format!("{}{name}", &path[..=end]),
        None => name.to_string(),
    }
}

/// A new private file next to the target; `None` if the folder does not allow
/// creating one. Any other failure removes what may have been created.
async fn create_temp(
    sftp: &mut dyn SftpSession,
    target: &str,
) -> Result<Option<(String, Box<dyn ExclusiveFileWriter>)>, BeginFailure> {
    let temp = sibling(target, &format!("{TEMP_PREFIX}{}", Uuid::new_v4().simple()));
    match sftp.create_private_file_writer(&temp).await {
        Ok(writer) => Ok(Some((temp, writer))),
        Err(SshError::SftpPermissionDenied(_)) => Ok(None),
        Err(err) => {
            let open_sent = !err.is_unsent_open();
            let leftover = if open_sent && !err.is_refused_open() {
                remove_temp(sftp, &temp).await
            } else {
                None
            };
            Err(BeginFailure {
                error: Box::new(err.into()),
                leftover,
                open_sent,
            })
        }
    }
}

/// Removes the temporary file; `Some(temp)` if it may still be there. The name
/// is random, so a folder swapped on the way cannot lead the removal to
/// another file.
pub async fn remove_temp(sftp: &mut dyn SftpSession, temp: &str) -> Option<String> {
    match sftp.remove(temp).await {
        Ok(()) | Err(SshError::SftpNoSuchFile(_)) => None,
        Err(err) => {
            tracing::warn!(error = %err, "could not remove the temporary upload file");
            Some(temp.to_string())
        }
    }
}

/// Whether the new file can have the owner and group of `old`. Where they
/// differ, the change is tried through the handle and undone again, so that
/// only the uploading user can read the file until it is complete.
async fn owner_can_be_kept(
    writer: &mut dyn ExclusiveFileWriter,
    old: &RemoteEntry,
) -> Result<bool, SshError> {
    let new = writer.attributes().await?;
    if (new.uid, new.gid) == (old.uid, old.gid) {
        return Ok(true);
    }
    let (Some(old_uid), Some(old_gid), Some(uid), Some(gid)) = (old.uid, old.gid, new.uid, new.gid)
    else {
        return Ok(false);
    };
    if let Err(err) = writer.set_owner(old_uid, old_gid).await {
        tracing::debug!(error = %err, "owner and group cannot be kept");
        return Ok(false);
    }
    let applied = writer.attributes().await?;
    if let Err(err) = writer.set_owner(uid, gid).await {
        tracing::debug!(error = %err, "owner of the temporary file cannot be restored");
        return Ok(false);
    }
    Ok((applied.uid, applied.gid) == (Some(old_uid), Some(old_gid)))
}

/// Starts the confirmed overwrite of `path`. Changes nothing but creating the
/// temporary file.
///
/// - Folder writable and owner and group can be kept: [`Replacement::Exchange`].
/// - Otherwise, normal channel: [`Replacement::InPlace`] if the user was told
///   ([`ConfirmedOverwrite::in_place`]), else [`REPLACE_IN_PLACE_UNCONFIRMED`].
/// - Otherwise, elevated: [`REPLACE_ELEVATED_NOT_POSSIBLE`].
pub async fn begin_replacement(
    sftp: &mut dyn SftpSession,
    path: &str,
    confirmed: &ConfirmedOverwrite,
) -> Result<Replacement, BeginFailure> {
    let Some(target) = inspect_confirmed(sftp, path, confirmed).await? else {
        return Ok(Replacement::Create {
            path: path.to_string(),
        });
    };
    if let Some((temp, mut writer)) = create_temp(sftp, &target.path).await? {
        let kept = owner_can_be_kept(writer.as_mut(), &target.entry).await;
        if matches!(kept, Ok(true)) {
            return Ok(Replacement::Exchange(Box::new(Exchange {
                target: target.path,
                temp,
                writer,
                original: target.entry,
                confirmed: confirmed.clone(),
            })));
        }
        drop(writer);
        let leftover = remove_temp(sftp, &temp).await;
        // A leftover is reported instead of going on without saying so.
        if let Err(err) = kept {
            return Err(BeginFailure {
                error: Box::new(err.into()),
                leftover,
                open_sent: true,
            });
        }
        if leftover.is_some() {
            return Err(BeginFailure {
                error: Box::new(temp_left(&temp)),
                leftover,
                open_sent: true,
            });
        }
    }
    let refused = |error: CommandError| BeginFailure {
        error: Box::new(error),
        leftover: None,
        open_sent: true,
    };
    if sftp.runs_elevated() {
        return Err(refused(CommandError::with_code(
            format!(
                "{}: with elevated rights a file is only replaced as a whole, which needs a \
                 writable folder and the same owner and group",
                target.path
            ),
            REPLACE_ELEVATED_NOT_POSSIBLE,
        )));
    }
    if !confirmed.in_place {
        return Err(refused(CommandError::with_code(
            format!(
                "{} can only be written in place now, which was not confirmed",
                target.path
            ),
            REPLACE_IN_PLACE_UNCONFIRMED,
        )));
    }
    Ok(Replacement::InPlace { path: target.path })
}

fn temp_left(temp: &str) -> CommandError {
    CommandError::with_code(
        format!("The temporary file could not be removed: '{temp}'"),
        REPLACE_TEMP_LEFT,
    )
}

/// Gives the new file the owner, group and permissions of `old`, through the
/// open handle, and reads them back.
async fn apply_attributes(
    writer: &mut dyn ExclusiveFileWriter,
    old: &RemoteEntry,
) -> CommandResult<()> {
    let failed = |reason: String| {
        CommandError::with_code(
            format!(
                "The new file could not get the permissions, owner and group of {}: {reason}",
                old.path
            ),
            REPLACE_ATTRIBUTES_FAILED,
        )
    };
    let new = writer
        .attributes()
        .await
        .map_err(|e| failed(e.to_string()))?;
    // Owner first: changing it clears set-uid and set-gid.
    if (new.uid, new.gid) != (old.uid, old.gid) {
        let (Some(uid), Some(gid)) = (old.uid, old.gid) else {
            return Err(failed("owner or group is not reported".into()));
        };
        writer
            .set_owner(uid, gid)
            .await
            .map_err(|e| failed(e.to_string()))?;
    }
    // `None`: an operating system without permission bits.
    if new.permissions.is_some() {
        writer
            .set_permissions(old.permissions)
            .await
            .map_err(|e| failed(e.to_string()))?;
    }
    let applied = writer
        .attributes()
        .await
        .map_err(|e| failed(e.to_string()))?;
    if (applied.uid, applied.gid) != (old.uid, old.gid)
        || applied
            .permissions
            .is_some_and(|mode| mode != old.permissions)
    {
        return Err(failed("the server did not apply them".into()));
    }
    Ok(())
}

/// Puts the completely written temporary file in place of the target. The
/// target is looked at again first: a link that leads elsewhere, a folder or a
/// special file ends the upload.
///
/// With `posix-rename@openssh.com` this is one step. Without it the target is
/// removed and the temporary file renamed; if that rename fails, the temporary
/// file stays ([`REPLACE_RENAME_FAILED`]).
pub async fn finish_replacement(
    sftp: &mut dyn SftpSession,
    path: &str,
    exchange: Exchange,
) -> Result<(), FinishFailure> {
    use FinishFailure::{Discard, Keep};
    let Exchange {
        target,
        temp,
        mut writer,
        original,
        confirmed,
    } = exchange;
    let current = inspect_confirmed(sftp, path, &confirmed)
        .await
        .map_err(Discard)?;
    let old = current.as_ref().map_or(&original, |t| &t.entry);
    apply_attributes(writer.as_mut(), old)
        .await
        .map_err(Discard)?;
    writer.finish().await.map_err(|e| Discard(e.into()))?;
    if current.is_none() {
        // The target is gone meanwhile; a plain rename overwrites nothing.
        return sftp
            .rename(&temp, &target)
            .await
            .map_err(|e| Discard(e.into()));
    }
    if sftp
        .posix_rename(&temp, &target)
        .await
        .map_err(|e| Discard(e.into()))?
    {
        return Ok(());
    }
    let rename_failed = |cause: SshError| {
        CommandError::with_code(
            format!(
                "{target} may have been removed, and the rename failed ({cause}); the new content is \
                 in: '{temp}'"
            ),
            REPLACE_RENAME_FAILED,
        )
    };
    if let Err(err) = sftp.remove(&target).await {
        // An unanswered removal may have happened: the temporary file is only
        // given up while the target is seen to be there.
        return Err(match sftp.lstat(&target).await {
            Ok(_) => Discard(err.into()),
            Err(_) => Keep(rename_failed(err)),
        });
    }
    sftp.rename(&temp, &target)
        .await
        .map_err(|e| Keep(rename_failed(e)))
}

/// What the overwrite confirmation for `path` has to say; `None` if nothing is
/// there. On the normal channel a temporary file is created next to the target
/// and removed again to see whether the exchange is possible. The elevated
/// channel has no writing into the file, so nothing is probed there.
pub async fn preview_overwrite(
    sftp: &mut dyn SftpSession,
    path: &str,
) -> CommandResult<Option<ConfirmedOverwrite>> {
    let Some(target) = inspect(sftp, path).await? else {
        return Ok(None);
    };
    let mut shown = ConfirmedOverwrite {
        link_target: target.link_target,
        in_place: false,
    };
    if sftp.runs_elevated() {
        return Ok(Some(shown));
    }
    let Some((temp, mut writer)) = create_temp(sftp, &target.path).await.map_err(|failure| {
        failure
            .leftover
            .as_deref()
            .map_or(*failure.error, temp_left)
    })?
    else {
        shown.in_place = true;
        return Ok(Some(shown));
    };
    let kept = owner_can_be_kept(writer.as_mut(), &target.entry).await;
    if let Err(err) = writer.finish().await {
        tracing::debug!(error = %err, "closing the probe file failed");
    }
    if let Some(left) = remove_temp(sftp, &temp).await {
        return Err(temp_left(&left));
    }
    shown.in_place = !kept?;
    Ok(Some(shown))
}

#[cfg(test)]
mod tests;
