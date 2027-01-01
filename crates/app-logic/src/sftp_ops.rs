//! Issue #849: the pure SFTP logic of the file browser — recursive walk,
//! delete, chmod/chown, mode-bit calculation, owner-name resolution and
//! overwrite-rename; also the folder checks of a folder upload and the
//! removal of an upload's partial file (issue #2270) and the replacement of an
//! existing file by an upload (issue #2275, [`replace`]). Everything here works on a `&mut dyn SftpSession` and
//! a small progress/stop trait ([`OpProgress`]); the elevated channel and
//! its types stay in `app-shell` and are never visible here (the compiler
//! and a source-scan test in `app-shell` enforce that).

use async_trait::async_trait;
use ssh_manager_core::ssh::{RemoteEntry, SftpSession, SshError};

use crate::error::{CommandError, CommandResult};

pub mod replace;
mod upload_tree;
pub use upload_tree::{UploadTree, UPLOAD_FOLDER_NOT_PRIVATE};

/// Error code: the typed owner is no number and not on the server.
pub const CHOWN_UNKNOWN_USER: &str = "CHOWN_UNKNOWN_USER";
/// Error code: the typed group is no number and not on the server.
pub const CHOWN_UNKNOWN_GROUP: &str = "CHOWN_UNKNOWN_GROUP";
/// Error code: neither owner nor group was given.
pub const CHOWN_NOTHING_TO_CHANGE: &str = "CHOWN_NOTHING_TO_CHANGE";

/// Progress and stop handling of one running file operation.
pub trait OpProgress: Send + Sync {
    /// Stopped by the user (button or confirmed dialog). Checked before each
    /// entry; what was already changed stays changed.
    fn is_user_stopped(&self) -> bool;
    /// The recursion found a folder and now counts entries.
    fn begin_entries(&self);
    /// Reports progress: `done` entries of `total` (`None` while unknown).
    fn set_files(&self, done: u64, total: Option<u64>);
    /// One more entry is done.
    fn add_files_done(&self);
}

/// Lists one remote directory. Separate from [`SftpSession`] so a caller can
/// take (and release) its channel lock per listing.
#[async_trait]
pub trait DirLister: Send {
    /// The entries directly inside `path`.
    async fn list_dir(&mut self, path: &str) -> CommandResult<Vec<RemoteEntry>>;
}

/// Spec 0054, part 3: keeps a recursive delete/chmod/chown inside the
/// selected folder while the tree changes under it. Paths are resolved by
/// the server on every call, so a folder that is replaced by a symbolic link
/// after it was read would lead the next call on a path below it elsewhere.
/// Right before each call on a path, [`InsideRoot::check`] confirms that the
/// path still resolves to the same place below the root: by the server's
/// link-resolving canonical path against the root's (one request), or,
/// where the server does not answer that (or, on the normal channel, answers
/// differently), by `lstat` of every component below the root (one request
/// per level). Check and
/// call are separate requests by path, so a change between them is not
/// seen; path-based SFTP offers nothing to close that short window. The
/// elevated channel therefore runs delete, chown and (without special bits)
/// chmod on the server ([`server_side`]) where the tools are known to be
/// safe, and uses these checks as its fallback.
///
/// The root is taken as the user selected it: the callers `lstat` it right
/// before (for chmod/chown a link there stops the operation). On the
/// elevated channel the folders above the root are pinned as well: the
/// server's canonical path of the root must be the selected path itself, or
/// every folder from `/` down to the root must be an `lstat`ed non-link
/// folder (every check walks that chain again when no canonical root was
/// known), and a canonical answer that differs or is missing later is a
/// change, not a reason to ask `lstat` below the root only
/// ([`InsideRoot::new`], [`pin_parent`]); a relative selected path is made
/// absolute first ([`absolute_selected`]). Replacing
/// the root or a parent after that needs write access above it. The normal
/// channel keeps the canonical shortcut only for the equal path, so it never
/// accepts what the `lstat` chain rejects.
struct InsideRoot {
    root: String,
    canonical_root: Option<String>,
    elevated: bool,
}

impl InsideRoot {
    /// Elevated: pins the root and every folder above it. A canonical path
    /// other than the selected one, or a link met on the `lstat` chain from
    /// `/` (used when the server does not answer the canonical request), is
    /// [`SshError::SftpTreeChanged`] before anything is changed. Normal
    /// channel: the shortcut is kept only for the equal path and the `lstat`
    /// chain below the root decides otherwise.
    async fn new(sftp: &mut dyn SftpSession, root: &str) -> Result<Self, SshError> {
        let elevated = sftp.runs_elevated();
        let canonical_root = match sftp.real_path(root).await {
            Ok(canonical) if normalized(&canonical) == normalized(root) => Some(canonical),
            Ok(_) if elevated => return Err(Self::changed(root)),
            Err(_) if elevated => {
                Self::lstat_chain(sftp, root, root).await?;
                None
            }
            _ => None,
        };
        Ok(Self {
            root: root.to_string(),
            canonical_root,
            elevated,
        })
    }

    /// `Ok` when every component of `folder`, from `/` down, is a folder and
    /// no link (a different `lstat` answer is a replacement: the tree-changed
    /// error names `path`).
    async fn lstat_chain(
        sftp: &mut dyn SftpSession,
        folder: &str,
        path: &str,
    ) -> Result<(), SshError> {
        Self::walk_chain(sftp, "/", folder, path, |_, _| true).await
    }

    /// Checks the folder `start` and every folder below it along the names of
    /// `below`: each must be a folder and no link, and `accept` gets the
    /// number of names walked so far (0 for `start`) and the entry. A refusal
    /// is the tree-changed error naming `path`.
    async fn walk_chain(
        sftp: &mut dyn SftpSession,
        start: &str,
        below: &str,
        path: &str,
        mut accept: impl FnMut(usize, &RemoteEntry) -> bool + Send,
    ) -> Result<(), SshError> {
        let mut current = start.to_string();
        let mut names = below.split('/').filter(|n| !n.is_empty());
        let mut depth = 0;
        loop {
            let entry = sftp.lstat(&current).await?;
            if entry.is_symlink || !entry.is_dir || !accept(depth, &entry) {
                return Err(Self::changed(path));
            }
            let Some(name) = names.next() else {
                return Ok(());
            };
            current = Self::join(&current, name);
            depth += 1;
        }
    }

    /// `rel` (names below the root joined with `/`, empty for the root
    /// itself) appended to `base`.
    fn join(base: &str, rel: &str) -> String {
        if rel.is_empty() {
            return base.to_string();
        }
        format!("{}/{rel}", base.trim_end_matches('/'))
    }

    /// `rel` of the entry `name` inside the folder at `rel`.
    fn child(rel: &str, name: &str) -> String {
        if rel.is_empty() {
            name.to_string()
        } else {
            format!("{rel}/{name}")
        }
    }

    /// `Ok` when `path` (found at `rel` below the root) still resolves to
    /// `rel` below the root without passing a symbolic link. With
    /// `follows_last`, the last component must not be a link either (the
    /// call acts on what it points to, like `SETSTAT` or a listing).
    async fn check(
        &self,
        sftp: &mut dyn SftpSession,
        path: &str,
        rel: &str,
        follows_last: bool,
    ) -> Result<(), SshError> {
        let (checked_path, checked_rel) = if follows_last {
            (path.to_string(), rel)
        } else {
            let parent_rel = rel.rsplit_once('/').map_or("", |(parent, _)| parent);
            (Self::join(&self.root, parent_rel), parent_rel)
        };
        if let Some(canonical_root) = &self.canonical_root {
            match sftp.real_path(&checked_path).await {
                Ok(real)
                    if normalized(&real)
                        == normalized(&Self::join(canonical_root, checked_rel)) =>
                {
                    return Ok(());
                }
                // Elevated: the root and the folders above it were pinned at
                // the start by the canonical path, so another answer, or no
                // answer any more, cannot be told from a replacement.
                _ if self.elevated => return Err(Self::changed(path)),
                _ => {}
            }
        } else if self.elevated {
            // No canonical root: the folders above the root were pinned by
            // the `lstat` chain from `/`, so it is walked again from there.
            Self::lstat_chain(sftp, &self.root, path).await?;
        }
        // Without a matching canonical path (none, or written differently):
        // every component from the root down must still be a folder and no
        // link; with `follows_last`, the entry itself must at least be no
        // link. This decides on its own, the canonical path only saves the
        // round trips.
        let names: Vec<&str> = checked_rel.split('/').filter(|n| !n.is_empty()).collect();
        let mut current = self.root.clone();
        let root = sftp.lstat(&current).await?;
        if root.is_symlink || !root.is_dir {
            return Err(Self::changed(path));
        }
        for (i, name) in names.iter().enumerate() {
            current = Self::join(&current, name);
            let entry = sftp.lstat(&current).await?;
            let is_entry_itself = follows_last && i + 1 == names.len();
            if entry.is_symlink || (!entry.is_dir && !is_entry_itself) {
                return Err(Self::changed(path));
            }
        }
        Ok(())
    }

    fn changed(path: &str) -> SshError {
        SshError::SftpTreeChanged(path.to_string())
    }
}

/// The selected `path` as an absolute path. On the elevated channel a
/// relative one (entries are `./name` or `name`) is
/// appended to the absolute path of `.` (the home folder; plain `REALPATH` when
/// the server lacks the link-resolving form) once, so the pin of the folders above
/// it, the server command and the checks all work on the same absolute path.
/// A `..` part (also in an absolute path), a `.` part in an absolute path
/// and an empty path end in [`SshError::SftpTreeChanged`]; `.` parts of a
/// relative path are dropped, and a relative path with nothing left (`.`,
/// `./`, `./.`: the home folder itself) is refused the same way. A server that does not answer the canonical request cannot place the
/// relative path: that is [`SshError::SftpTreeChanged`], nothing is changed.
/// Absolute paths and the normal channel are returned unchanged.
pub async fn absolute_selected(sftp: &mut dyn SftpSession, path: &str) -> Result<String, SshError> {
    if !sftp.runs_elevated() {
        return Ok(path.to_string());
    }
    absolute_path(sftp, path).await
}

/// [`absolute_selected`]'s rules on either channel.
async fn absolute_path(sftp: &mut dyn SftpSession, path: &str) -> Result<String, SshError> {
    // A selection made only of current-folder parts names the home folder
    // itself, which no elevated delete, chmod or chown takes as its target.
    if !path.is_empty()
        && !path.starts_with('/')
        && path.split('/').all(|part| part.is_empty() || part == ".")
    {
        return Err(InsideRoot::changed(path));
    }
    absolute_folder(sftp, path).await
}

/// [`absolute_path`] that also takes the home folder itself (`.`), as the
/// destination of an upload may be.
async fn absolute_folder(sftp: &mut dyn SftpSession, path: &str) -> Result<String, SshError> {
    // `..` (and an empty path) is refused
    // before any pin: a server without the canonical request would accept
    // the `lstat` chain of a path that walks out of the selection. A `.`
    // component stays valid in a relative path only.
    let absolute = path.starts_with('/');
    if path.is_empty()
        || path
            .split('/')
            .any(|part| part == ".." || (absolute && part == "."))
    {
        return Err(InsideRoot::changed(path));
    }
    if absolute {
        return Ok(path.to_string());
    }
    let base = sftp
        .home_path()
        .await
        .map_err(|_| InsideRoot::changed(path))?;
    if !base.starts_with('/') {
        return Err(InsideRoot::changed(path));
    }
    let rel: Vec<&str> = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    Ok(InsideRoot::join(&base, &rel.join("/")))
}

/// Elevated channel, entries that are no recursive folder walk (a file, or a
/// folder changed non-recursively): the folders above `path` must be what the
/// selection showed, so a parent replaced by a link is not followed by the
/// removal or `SETSTAT`. Same rule as [`InsideRoot::new`] for the folder that
/// holds `path`.
async fn pin_parent(sftp: &mut dyn SftpSession, path: &str) -> Result<(), SshError> {
    if !sftp.runs_elevated() {
        return Ok(());
    }
    let parent = match normalized(path).rsplit_once('/') {
        Some(("", _)) | None => "/".to_string(),
        Some((parent, _)) => parent.to_string(),
    };
    match sftp.real_path(&parent).await {
        Ok(canonical) if normalized(&canonical) == parent => Ok(()),
        Ok(_) => Err(InsideRoot::changed(path)),
        Err(_) => InsideRoot::lstat_chain(sftp, &parent, path).await,
    }
}

/// Issue #2270: removes the file an upload created and could not finish, on the
/// normal channel only, and only while nobody else can have swapped what the
/// name leads to between the checks and the `REMOVE` (a separate request).
///
/// `created_uid` is the owner of the file as read right after the upload
/// created it, so whoever puts something else at the name later cannot choose
/// whom the folders are compared with. The entry at the name must be a regular
/// file of that owner, no link. Every folder from `/` down to the one that
/// holds it must be a folder and no link, owned by root or `created_uid` and
/// not writable by group or others (a sticky folder, where others cannot
/// rename or remove what is not theirs, is fine). An owner or mode the server
/// does not report counts as untrusted. Otherwise, and always on the elevated
/// channel, nothing is removed and the error is
/// [`SshError::SftpTreeChanged`], so the caller names the file as incomplete.
/// A relative path is made absolute first. A server cannot be asked whether
/// the name is the very file the upload created, so replacing the file itself
/// by another regular file of the same owner is not seen.
pub async fn remove_created_file(
    sftp: &mut dyn SftpSession,
    path: &str,
    created_uid: u32,
) -> Result<(), SshError> {
    if sftp.runs_elevated() {
        return Err(InsideRoot::changed(path));
    }
    let absolute = absolute_path(sftp, path).await?;
    let parent = match normalized(&absolute).rsplit_once('/') {
        Some(("", _)) | None => "/".to_string(),
        Some((parent, _)) => parent.to_string(),
    };
    // Where the server does not answer, the walk below decides alone.
    if let Ok(canonical) = sftp.real_path(&parent).await {
        // A different canonical path means a link above (or a home folder
        // reached over a link): not removed.
        if normalized(&canonical) != parent {
            return Err(InsideRoot::changed(path));
        }
    }
    let entry = sftp.lstat(&absolute).await?;
    if entry.is_symlink
        || entry.is_dir
        || entry.is_regular_file != Some(true)
        || entry.uid != Some(created_uid)
    {
        return Err(InsideRoot::changed(path));
    }
    InsideRoot::walk_chain(sftp, "/", &parent, path, |_, folder| {
        only_root_or_owner_can_change(folder, created_uid, true)
    })
    .await?;
    sftp.remove(&absolute).await
}

/// Only root and `owner` can change what is in `folder`: it is owned by one of
/// them and has no write bit for group or others. With `sticky_suffices`, the
/// sticky bit counts too: others can then add entries but not touch these.
fn only_root_or_owner_can_change(folder: &RemoteEntry, owner: u32, sticky_suffices: bool) -> bool {
    const GROUP_OR_OTHER_WRITE: u32 = 0o022;
    const STICKY: u32 = 0o1000;
    folder.uid.is_some_and(|uid| uid == 0 || uid == owner)
        && (folder.permissions & GROUP_OR_OTHER_WRITE == 0
            || (sticky_suffices && folder.permissions & STICKY != 0))
}

/// `path` with repeated and trailing slashes dropped (the root `/` stays),
/// so two spellings of the same canonical path compare equal.
fn normalized(path: &str) -> String {
    let joined = path
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if path.starts_with('/') {
        format!("/{joined}")
    } else {
        joined
    }
}

/// Collects all directory paths under `root` (including `root`) and counts
/// the files. Directories are in discovery order (a directory appears after
/// its parent), so reversing gives a bottom-up order.
pub async fn walk_dirs_and_count_files(
    sftp: &mut dyn SftpSession,
    root: &str,
) -> Result<(Vec<String>, u64), SshError> {
    let mut dirs = vec![root.to_string()];
    let mut queue = vec![root.to_string()];
    let mut file_count = 0u64;
    while let Some(dir) = queue.pop() {
        let entries = sftp.list_dir(&dir).await?;
        for entry in entries {
            if entry.is_dir {
                queue.push(entry.path.clone());
                dirs.push(entry.path);
            } else {
                file_count += 1;
            }
        }
    }
    Ok((dirs, file_count))
}

/// Receives every entry of [`walk_tree`] right after its directory was
/// listed, before the next directory is listed. An error aborts the walk.
#[async_trait]
pub trait TreeVisitor: Send {
    async fn visit(&mut self, dir: &str, entry: RemoteEntry) -> CommandResult<()>;
}

/// Walks the tree below `root`, handing each entry together with the path of
/// the directory it was listed in to `visitor` as soon as that directory is
/// listed. A parent directory's own entry always comes before the entries
/// inside it. `Ok(None)`: stopped by the user before the walk finished.
pub async fn walk_tree(
    lister: &mut dyn DirLister,
    root: &str,
    op: &dyn OpProgress,
    visitor: &mut dyn TreeVisitor,
) -> CommandResult<Option<()>> {
    let mut queue = vec![root.to_string()];
    while let Some(dir) = queue.pop() {
        if op.is_user_stopped() {
            return Ok(None);
        }
        for entry in lister.list_dir(&dir).await? {
            if entry.is_dir {
                queue.push(entry.path.clone());
            }
            visitor.visit(&dir, entry).await?;
        }
    }
    Ok(Some(()))
}

/// Recursive delete. `lstat` instead of `stat`: `stat` follows symlinks, so a
/// symlink to a directory (`/var/www/current -> /etc`) would be taken for a
/// folder and the tree behind it deleted. `lstat` reports the link itself,
/// which is then only removed, never entered. Every listing and removal is
/// preceded by an [`InsideRoot`] check, so a folder replaced by a link while
/// the delete runs stops it instead of leading it outside the tree.
///
/// `Ok(None)` = stopped by the user; checked before each entry, what was
/// already deleted stays deleted.
pub async fn delete_recursive(
    sftp: &mut dyn SftpSession,
    path: &str,
    op: &dyn OpProgress,
) -> Result<Option<()>, SshError> {
    if op.is_user_stopped() {
        return Ok(None);
    }
    let path = &absolute_selected(sftp, path).await?;
    let root_entry = sftp.lstat(path).await?;
    if !root_entry.is_dir {
        pin_parent(sftp, path).await?;
        sftp.remove(path).await?;
        return Ok(Some(()));
    }

    op.begin_entries();
    let inside = InsideRoot::new(sftp, path).await?;
    // Folders as `(path, path relative to the root)`, a folder after its
    // parent; files are only counted here (the preview needs the counts)
    // and listed again per folder below.
    let mut dirs = vec![(path.to_string(), String::new())];
    let mut file_count = 0u64;
    let mut next = 0;
    while next < dirs.len() {
        let (dir, rel) = dirs[next].clone();
        next += 1;
        inside.check(sftp, &dir, &rel, true).await?;
        for entry in sftp.list_dir(&dir).await? {
            if entry.is_dir {
                let child_rel = InsideRoot::child(&rel, &entry.name);
                dirs.push((entry.path, child_rel));
            } else {
                file_count += 1;
            }
        }
    }
    op.set_files(0, Some(dirs.len() as u64 + file_count));
    for (dir, rel) in &dirs {
        if op.is_user_stopped() {
            return Ok(None);
        }
        inside.check(sftp, dir, rel, true).await?;
        let entries = sftp.list_dir(dir).await?;
        for entry in entries {
            if !entry.is_dir {
                if op.is_user_stopped() {
                    return Ok(None);
                }
                let entry_rel = InsideRoot::child(rel, &entry.name);
                inside.check(sftp, &entry.path, &entry_rel, false).await?;
                sftp.remove(&entry.path).await?;
                op.add_files_done();
            }
        }
    }
    for (dir, rel) in dirs.into_iter().rev() {
        if op.is_user_stopped() {
            return Ok(None);
        }
        inside.check(sftp, &dir, &rel, false).await?;
        sftp.remove_dir(&dir).await?;
        op.add_files_done();
    }
    Ok(Some(()))
}

/// Issue #624: the mode one entry gets during a recursive apply (like
/// `chmod -R` with capital `X`). Files get exactly the chosen rwx bits and
/// never a special bit. Folders get the chosen rwx bits plus execute for
/// every class that has read, so they stay enterable; their special bits
/// stay as they are unless the user changed them (`apply_special_bits`),
/// in which case the chosen ones apply to folders only.
pub fn recursive_entry_mode(entry: &RemoteEntry, mode: u32, apply_special_bits: bool) -> u32 {
    let rwx = mode & 0o777;
    if !entry.is_dir {
        return rwx;
    }
    let rwx = rwx | ((rwx & 0o444) >> 2);
    let special = if apply_special_bits {
        mode & 0o7000
    } else {
        entry.permissions & 0o7000
    };
    rwx | special
}

/// Core of `sftp_chmod`. Returns the number of changed entries; `Ok(None)`
/// = stopped by the user. Entries that are symlinks are skipped below the
/// root: SFTP `SETSTAT` follows links, so the mode would land on the link's
/// target outside the tree. Each listing and each change is preceded by an
/// [`InsideRoot`] check (an entry that became a link meanwhile, or a folder
/// on its way, stops the operation).
pub async fn chmod_recursive(
    sftp: &mut dyn SftpSession,
    path: &str,
    mode: u32,
    recursive: bool,
    apply_special_bits: bool,
    op: &dyn OpProgress,
) -> Result<Option<u64>, SshError> {
    let elevated = sftp.runs_elevated();
    // The normal channel changes a single entry without looking at it.
    if !recursive && !elevated {
        sftp.set_permissions(path, mode).await?;
        return Ok(Some(1));
    }
    let path = &absolute_selected(sftp, path).await?;
    // `lstat`: same symlink reasoning as in `delete_recursive`.
    let root_entry = sftp.lstat(path).await?;
    // `SETSTAT` follows a link, so the mode would land on its target; an
    // entry that is a link now was replaced after it was selected.
    if root_entry.is_symlink {
        return Err(InsideRoot::changed(path));
    }
    if !recursive || !root_entry.is_dir {
        pin_parent(sftp, path).await?;
        sftp.set_permissions(path, mode).await?;
        return Ok(Some(1));
    }

    // Read the whole tree first (with the original permissions) and change
    // afterwards: a folder that already lost the owner's execute bit could
    // not be listed any more when its turn comes.
    op.begin_entries();
    let inside = InsideRoot::new(sftp, path).await?;
    let mut all_paths = vec![(
        path.to_string(),
        String::new(),
        recursive_entry_mode(&root_entry, mode, apply_special_bits),
    )];
    let mut queue = vec![(path.to_string(), String::new())];
    while let Some((dir, rel)) = queue.pop() {
        if op.is_user_stopped() {
            return Ok(None);
        }
        inside.check(sftp, &dir, &rel, true).await?;
        let entries = sftp.list_dir(&dir).await?;
        for entry in entries {
            if entry.is_symlink {
                continue;
            }
            let entry_rel = InsideRoot::child(&rel, &entry.name);
            all_paths.push((
                entry.path.clone(),
                entry_rel.clone(),
                recursive_entry_mode(&entry, mode, apply_special_bits),
            ));
            if entry.is_dir {
                queue.push((entry.path, entry_rel));
            }
        }
    }
    // Deepest first, root last: once the root loses its execute bit no path
    // below it can be resolved any more.
    let count = all_paths.len() as u64;
    op.set_files(0, Some(count));
    for (entry_path, entry_rel, entry_mode) in all_paths.into_iter().rev() {
        if op.is_user_stopped() {
            return Ok(None);
        }
        // `SETSTAT` follows links, also in the last component.
        inside.check(sftp, &entry_path, &entry_rel, true).await?;
        sftp.set_permissions(&entry_path, entry_mode).await?;
        op.add_files_done();
    }
    Ok(Some(count))
}

/// `text` trimmed, `None` if absent or blank.
pub fn non_empty(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|t| !t.is_empty())
}

/// `true` for an all-digit id (also for empty text).
pub fn is_numeric_id(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

/// Resolves the typed owner/group to ids. Numbers need no lookup; a name is
/// looked up on the server through the **same channel** as the change (so an
/// elevated change reads the files with the elevated rights and a revoked
/// channel is noticed).
pub async fn resolve_chown_ids(
    sftp: &mut dyn SftpSession,
    owner: Option<&str>,
    group: Option<&str>,
) -> CommandResult<(Option<u32>, Option<u32>)> {
    use crate::owner_names::{load_id_names, resolve_group, resolve_user, IdLookupError};
    let (owner, group) = (non_empty(owner), non_empty(group));
    if owner.is_none() && group.is_none() {
        return Err(CommandError::with_code(
            "Neither owner nor group was given.",
            CHOWN_NOTHING_TO_CHANGE,
        ));
    }
    let needs_lookup =
        owner.is_some_and(|o| !is_numeric_id(o)) || group.is_some_and(|g| !is_numeric_id(g));
    let names = if needs_lookup {
        load_id_names(sftp).await
    } else {
        crate::owner_names::IdNames::default()
    };
    let map_err = |e: IdLookupError| match e {
        IdLookupError::UnknownUser(n) => {
            CommandError::with_code(format!("Unknown user: {n}"), CHOWN_UNKNOWN_USER)
        }
        IdLookupError::UnknownGroup(n) => {
            CommandError::with_code(format!("Unknown group: {n}"), CHOWN_UNKNOWN_GROUP)
        }
    };
    let uid = owner
        .map(|o| resolve_user(&names, o))
        .transpose()
        .map_err(map_err)?;
    let gid = group
        .map(|g| resolve_group(&names, g))
        .transpose()
        .map_err(map_err)?;
    Ok((uid, gid))
}

/// SFTP `SETSTAT` takes uid and gid as a pair: the side that stays gets the
/// entry's current id. Without a known current id nothing is guessed.
pub fn chown_target(
    entry: &RemoteEntry,
    uid: Option<u32>,
    gid: Option<u32>,
) -> Result<(u32, u32), SshError> {
    let missing = || {
        SshError::ChannelError(format!(
            "{}: the server did not report the current owner/group",
            entry.path
        ))
    };
    Ok((
        uid.or(entry.uid).ok_or_else(missing)?,
        gid.or(entry.gid).ok_or_else(missing)?,
    ))
}

/// Core of `sftp_chown`; mirrors `chmod_recursive` (read the whole tree
/// first, then change deepest-first, each step checked by [`InsideRoot`]).
/// Entries that are symlinks are skipped below the root so a link can never
/// lead the change outside the tree.
/// Returns the number of changed entries.
pub async fn chown_recursive(
    sftp: &mut dyn SftpSession,
    path: &str,
    uid: Option<u32>,
    gid: Option<u32>,
    recursive: bool,
    op: &dyn OpProgress,
) -> Result<Option<u64>, SshError> {
    if op.is_user_stopped() {
        return Ok(None);
    }
    let path = &absolute_selected(sftp, path).await?;
    // `lstat`: same symlink reasoning as `delete_recursive`.
    let root_entry = sftp.lstat(path).await?;
    // As in `chmod_recursive`: an entry that is a link now was replaced
    // (the normal channel refuses that for a recursive change only).
    if root_entry.is_symlink && (recursive || sftp.runs_elevated()) {
        return Err(InsideRoot::changed(path));
    }
    if !recursive || !root_entry.is_dir {
        pin_parent(sftp, path).await?;
        let (u, g) = chown_target(&root_entry, uid, gid)?;
        sftp.set_owner(path, u, g).await?;
        return Ok(Some(1));
    }
    op.begin_entries();
    let inside = InsideRoot::new(sftp, path).await?;
    let mut targets = vec![(
        path.to_string(),
        String::new(),
        chown_target(&root_entry, uid, gid)?,
    )];
    let mut queue = vec![(path.to_string(), String::new())];
    while let Some((dir, rel)) = queue.pop() {
        if op.is_user_stopped() {
            return Ok(None);
        }
        inside.check(sftp, &dir, &rel, true).await?;
        for entry in sftp.list_dir(&dir).await? {
            if entry.is_symlink {
                continue;
            }
            let entry_rel = InsideRoot::child(&rel, &entry.name);
            targets.push((
                entry.path.clone(),
                entry_rel.clone(),
                chown_target(&entry, uid, gid)?,
            ));
            if entry.is_dir {
                queue.push((entry.path, entry_rel));
            }
        }
    }
    let count = targets.len() as u64;
    op.set_files(0, Some(count));
    for (entry_path, entry_rel, (u, g)) in targets.into_iter().rev() {
        if op.is_user_stopped() {
            return Ok(None);
        }
        // `SETSTAT` follows links, also in the last component.
        inside.check(sftp, &entry_path, &entry_rel, true).await?;
        sftp.set_owner(&entry_path, u, g).await?;
        op.add_files_done();
    }
    Ok(Some(count))
}

/// Issue #625: rename/move onto an existing **file name** after the user
/// confirmed "overwrite". SFTP `RENAME` never replaces.
///
/// - Target is a folder: error, nothing is touched.
/// - Server with `posix-rename@openssh.com`: one atomic exchange.
/// - Otherwise: remove the target, then `rename`. If the `rename` fails, the
///   error says the target is already removed and the source is unchanged.
///
/// A failing `stat` of the target counts as "target missing": nothing
/// replaces anything, and the plain `rename` decides (it never overwrites,
/// and a revoked elevation fails there just the same).
pub async fn rename_replacing(
    sftp: &mut dyn SftpSession,
    from: &str,
    to: &str,
) -> Result<(), SshError> {
    if from == to {
        return Ok(());
    }
    match sftp.stat(to).await {
        Ok(entry) if entry.is_dir => {
            return Err(SshError::ChannelError(format!(
                "Das Ziel '{to}' ist ein Ordner und kann nicht ersetzt werden."
            )));
        }
        Ok(_) => {}
        Err(_) => return sftp.rename(from, to).await,
    }
    if sftp.posix_rename(from, to).await? {
        return Ok(());
    }
    sftp.remove(to).await?;
    sftp.rename(from, to).await.map_err(|e| {
        SshError::ChannelError(format!(
            "Das Ziel '{to}' wurde bereits entfernt, aber das Umbenennen von '{from}' ist \
             fehlgeschlagen; die Quelle ist unverändert: {e}"
        ))
    })
}

pub mod server_side;

#[cfg(test)]
mod tests;
