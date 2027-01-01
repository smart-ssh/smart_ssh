//! Issue #2275: an existing file is replaced only once the new content is
//! complete. [`begin_replacement`] decides how a confirmed overwrite is done
//! (exchange of a temporary file, or writing into the existing file),
//! [`finish_replacement`] exchanges the files and [`preview_overwrite`] tells
//! the user beforehand.

use serde::{Deserialize, Serialize};
use ssh_manager_core::ssh::{
    ExclusiveFileWriter, OpenFileAttributes, RemoteEntry, SftpSession, SshError,
};
use uuid::Uuid;

use super::{normalized, pin_parent};
use crate::error::{CommandError, CommandResult};

/// Error code: the link has no target, or the target cannot be determined.
pub const REPLACE_LINK_UNRESOLVED: &str = "SFTP_REPLACE_LINK_UNRESOLVED";
/// Error code: the path leads elsewhere than what the user confirmed.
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
/// Error code: owner, group or permissions of the target are not those the
/// user confirmed or the upload started with.
pub const REPLACE_TARGET_CHANGED: &str = "SFTP_REPLACE_TARGET_CHANGED";
/// Error code: the temporary file could not be made private.
pub const REPLACE_TEMP_NOT_PRIVATE: &str = "SFTP_REPLACE_TEMP_NOT_PRIVATE";
/// Error code: the old file is or may be gone and the new one kept its temporary name.
/// The message ends in `: '<path>'`.
pub const REPLACE_RENAME_FAILED: &str = "SFTP_REPLACE_RENAME_FAILED";
/// Error code: a temporary file (of the preview or of an upload) could not be
/// removed. The message ends in `: '<path>'`.
pub const REPLACE_TEMP_LEFT: &str = "SFTP_REPLACE_TEMP_LEFT";

/// Name prefix of the temporary file next to the target.
pub const TEMP_PREFIX: &str = ".smartssh-tmp-";

/// What the user was shown about one overwrite, and therefore agreed to. The
/// upload compares it with what it finds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmedOverwrite {
    /// The file that is replaced where it is not the chosen path itself: the
    /// target of a link there, or the file behind a linked folder above it.
    pub link_target: Option<String>,
    /// The content is written into the existing file, so a stopped upload can
    /// leave it incomplete.
    pub in_place: bool,
    /// Owner, group and permissions of that file as the preview saw them.
    #[serde(default)]
    pub seen: Option<SeenFile>,
}

/// What identifies the confirmed file beyond its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenFile {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub permissions: u32,
}

impl SeenFile {
    fn of(entry: &RemoteEntry) -> Self {
        Self {
            uid: entry.uid,
            gid: entry.gid,
            permissions: entry.permissions & 0o7777,
        }
    }

    /// Whether the open file has these attributes, as far as both report them.
    fn matches(&self, open: &OpenFileAttributes) -> bool {
        fn same(a: Option<u32>, b: Option<u32>) -> bool {
            a.zip(b).is_none_or(|(a, b)| a == b)
        }
        same(self.uid, open.uid)
            && same(self.gid, open.gid)
            && same(Some(self.permissions), open.permissions)
    }
}

/// How a confirmed overwrite is done.
pub enum Replacement {
    /// Nothing is there any more: a plain exclusive create at `path`.
    Create { path: String },
    /// Into the existing regular file at `path`, which had the attributes
    /// `checked`: open it without truncating and call [`truncate_checked`].
    InPlace { path: String, checked: SeenFile },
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
    let (resolved, entry) = if entry.is_symlink {
        let resolved = sftp
            .resolve_link_target(path)
            .await
            .map_err(|e| link_unresolved(path, &e))?;
        let entry = match sftp.lstat(&resolved).await {
            Ok(entry) => entry,
            Err(e @ SshError::SftpNoSuchFile(_)) => return Err(link_unresolved(path, &e)),
            Err(e) => return Err(e.into()),
        };
        (resolved, entry)
    } else {
        match canonical_in_folder(sftp, path).await {
            Some(canonical) => {
                let entry = sftp.lstat(&canonical).await?;
                (canonical, entry)
            }
            None => (path.to_string(), entry),
        }
    };
    let link_target = (resolved != path).then(|| resolved.clone());
    let path = resolved;
    if entry.is_dir || entry.is_symlink || entry.is_regular_file != Some(true) {
        return Err(CommandError::with_code(
            format!("Only a regular file can be replaced: {path}"),
            REPLACE_NOT_A_FILE,
        ));
    }
    // With elevated rights nothing on the way to the file may lead elsewhere.
    if sftp.runs_elevated() {
        pin_parent(sftp, &path).await?;
    }
    Ok(Some(Target {
        path,
        link_target,
        entry,
    }))
}

/// The folder of `path` (with its separator) and the name in it.
fn split_name(path: &str) -> (&str, &str) {
    // Paths of the local pseudo-server on Windows also use backslashes.
    let backslash = cfg!(windows) && !path.starts_with('/');
    let end = path.rfind(|c| c == '/' || (backslash && c == '\\'));
    path.split_at(end.map_or(0, |end| end + 1))
}

/// Where the file at `path` (no link itself) really lies, if a folder above it
/// leads elsewhere. `None` if it does not, or if the server cannot tell (no
/// `expand-path@openssh.com`); then the chosen path is used as it is.
async fn canonical_in_folder(sftp: &mut dyn SftpSession, path: &str) -> Option<String> {
    let (folder, name) = split_name(path);
    let trimmed = folder.trim_end_matches(['/', '\\']);
    let asked = match (trimmed.is_empty(), folder.is_empty()) {
        (true, true) => ".",
        (true, false) => "/",
        _ => trimmed,
    };
    let canonical = sftp.resolve_link_target(asked).await.ok()?;
    let separator = if cfg!(windows) && !canonical.starts_with('/') {
        "\\"
    } else {
        "/"
    };
    let stem = canonical.trim_end_matches(['/', '\\']);
    let joined = format!("{stem}{separator}{name}");
    let plain = |p: &str| {
        let p = if cfg!(windows) {
            p.replace('\\', "/")
        } else {
            p.to_string()
        };
        normalized(&p)
    };
    (plain(&joined) != plain(path)).then_some(joined)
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
            format!("{path} no longer leads to the confirmed file"),
            REPLACE_LINK_CHANGED,
        ));
    }
    if let (Some(seen), Some(target)) = (confirmed.seen, &target) {
        if seen != SeenFile::of(&target.entry) {
            return Err(target_changed(&target.path));
        }
    }
    Ok(target)
}

fn target_changed(path: &str) -> CommandError {
    CommandError::with_code(
        format!("Owner, group or permissions of {path} changed"),
        REPLACE_TARGET_CHANGED,
    )
}

/// `name` in the folder of `path`.
fn sibling(path: &str, name: &str) -> String {
    format!("{}{name}", split_name(path).0)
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
                match sftp.remove(&temp).await {
                    // The open most likely never created it.
                    Ok(()) | Err(SshError::SftpNoSuchFile(_)) => None,
                    Err(_) => Some(temp.clone()),
                }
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

/// Removes a temporary file that was created; `Some(temp)` if it may still be
/// there. "No such file" counts as that: a folder on the way may have been
/// moved, and the file with it. The name is random, so a swapped folder cannot
/// lead the removal to another file.
pub async fn remove_temp(sftp: &mut dyn SftpSession, temp: &str) -> Option<String> {
    match sftp.remove(temp).await {
        Ok(()) => None,
        Err(err) => {
            tracing::warn!(error = %err, "could not remove the temporary upload file");
            Some(temp.to_string())
        }
    }
}

/// Whether a new file can get the owner and group of the old one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerProbe {
    /// It has them from the start.
    Same,
    /// The server allows the change.
    Changeable,
    Fixed,
}

/// Tries the change of owner and group on the empty file behind `writer`.
/// "Permission denied", a change that was not applied and differing files
/// without a reported owner or group mean [`OwnerProbe::Fixed`]; every error
/// other than "permission denied" is returned. A file this changed
/// must not get content: someone else could read it.
async fn probe_owner(
    writer: &mut dyn ExclusiveFileWriter,
    old: &RemoteEntry,
) -> Result<OwnerProbe, SshError> {
    let new = writer.attributes().await?;
    if (new.uid, new.gid) == (old.uid, old.gid) {
        return Ok(OwnerProbe::Same);
    }
    let (Some(old_uid), Some(old_gid), Some(uid), Some(gid)) = (old.uid, old.gid, new.uid, new.gid)
    else {
        return Ok(OwnerProbe::Fixed);
    };
    match writer.set_owner(old_uid, old_gid).await {
        Ok(()) => {}
        Err(SshError::SftpPermissionDenied(_)) => return Ok(OwnerProbe::Fixed),
        Err(err) => return Err(err),
    }
    let applied = writer.attributes().await?;
    // Given back so the probe file can be removed in a sticky folder.
    match writer.set_owner(uid, gid).await {
        Ok(()) => {}
        Err(SshError::SftpPermissionDenied(_)) => return Ok(OwnerProbe::Fixed),
        Err(err) => return Err(err),
    }
    Ok(
        if (applied.uid, applied.gid) == (Some(old_uid), Some(old_gid)) {
            OwnerProbe::Changeable
        } else {
            OwnerProbe::Fixed
        },
    )
}

/// Makes sure that only its owner can read the file behind `writer`, before
/// anything is written to it. A server may ignore the mode asked for at the
/// open. Where no permission bits are reported (Windows) there are none.
async fn ensure_private(writer: &mut dyn ExclusiveFileWriter) -> CommandResult<()> {
    let refused = |reason: String| {
        CommandError::with_code(
            format!("The temporary file could not be made private: {reason}"),
            REPLACE_TEMP_NOT_PRIVATE,
        )
    };
    let loose = |a: &OpenFileAttributes| a.permissions.is_some_and(|mode| mode & 0o077 != 0);
    let read = |e: SshError| refused(e.to_string());
    if !loose(&writer.attributes().await.map_err(read)?) {
        return Ok(());
    }
    writer.set_permissions(0o600).await.map_err(read)?;
    if loose(&writer.attributes().await.map_err(read)?) {
        return Err(refused("the server did not apply mode 0600".into()));
    }
    Ok(())
}

/// The exchange with the new file `temp`, once it is private; else the file is
/// removed again.
async fn start_exchange(
    sftp: &mut dyn SftpSession,
    (temp, mut writer): (String, Box<dyn ExclusiveFileWriter>),
    target: Target,
    confirmed: &ConfirmedOverwrite,
) -> Result<Replacement, BeginFailure> {
    if let Err(error) = ensure_private(writer.as_mut()).await {
        drop(writer);
        return Err(BeginFailure {
            error: Box::new(error),
            leftover: remove_temp(sftp, &temp).await,
            open_sent: true,
        });
    }
    Ok(Replacement::Exchange(Box::new(Exchange {
        target: target.path,
        temp,
        writer,
        original: target.entry,
        confirmed: confirmed.clone(),
    })))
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
        let probe = probe_owner(writer.as_mut(), &target.entry).await;
        if matches!(probe, Ok(OwnerProbe::Same)) {
            return start_exchange(sftp, (temp, writer), target, confirmed).await;
        }
        drop(writer);
        let leftover = remove_temp(sftp, &temp).await;
        // A leftover is reported instead of going on without saying so.
        let failed = match &probe {
            Err(_) => true,
            Ok(_) => leftover.is_some(),
        };
        if failed {
            let error = probe.err().map_or_else(|| temp_left(&temp), Into::into);
            return Err(BeginFailure {
                error: Box::new(error),
                leftover,
                open_sent: true,
            });
        }
        // The content never goes into the file that had another owner.
        if matches!(probe, Ok(OwnerProbe::Changeable)) {
            if let Some(content) = create_temp(sftp, &target.path).await? {
                return start_exchange(sftp, content, target, confirmed).await;
            }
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
    Ok(Replacement::InPlace {
        checked: SeenFile::of(&target.entry),
        path: target.path,
    })
}

/// Empties the file opened for writing in place, through the handle and only
/// if it still has the attributes the check saw. This cannot tell one file
/// from another with the same owner, group and permissions.
pub async fn truncate_checked(
    writer: &mut dyn ExclusiveFileWriter,
    path: &str,
    checked: &SeenFile,
) -> CommandResult<()> {
    if !checked.matches(&writer.attributes().await?) {
        return Err(target_changed(path));
    }
    writer.truncate().await?;
    Ok(())
}

fn temp_left(temp: &str) -> CommandError {
    CommandError::with_code(
        format!("The temporary file could not be removed: '{temp}'"),
        REPLACE_TEMP_LEFT,
    )
    .with_leftover_path(Some(temp.to_string()))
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
    // New content does not inherit set-uid or set-gid.
    let mode = old.permissions & 0o1777;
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
            .set_permissions(mode)
            .await
            .map_err(|e| failed(e.to_string()))?;
    }
    let applied = writer
        .attributes()
        .await
        .map_err(|e| failed(e.to_string()))?;
    if (applied.uid, applied.gid) != (old.uid, old.gid)
        || applied.permissions.is_some_and(|applied| applied != mode)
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
    // Attributes come from the file the upload started with, not from
    // whatever holds the name now.
    if let Some(now) = &current {
        if SeenFile::of(&now.entry) != SeenFile::of(&original) {
            return Err(Discard(target_changed(&target)));
        }
    }
    let old = &original;
    apply_attributes(writer.as_mut(), old)
        .await
        .map_err(Discard)?;
    writer.finish().await.map_err(|e| Discard(e.into()))?;
    if current.is_none() {
        // The target is gone meanwhile; whatever appears there now stays.
        return sftp
            .rename_new(&temp, &target)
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
        .with_leftover_path(Some(temp.clone()))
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
        seen: Some(SeenFile::of(&target.entry)),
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
    let probe = probe_owner(writer.as_mut(), &target.entry).await;
    if let Err(err) = writer.finish().await {
        tracing::debug!(error = %err, "closing the probe file failed");
    }
    if let Some(left) = remove_temp(sftp, &temp).await {
        return Err(temp_left(&left));
    }
    shown.in_place = probe? == OwnerProbe::Fixed;
    Ok(Some(shown))
}

#[cfg(test)]
mod tests;
