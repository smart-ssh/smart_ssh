//! Ownership and permission checks for a data directory override (issue
//! #1717, Spec 0115).
//!
//! The pointer file and the data directory it names hold everything of an
//! instance (database, host keys, settings, key wrapping file). They only
//! take effect when other local accounts cannot place or change them (a
//! group-writable data directory is accepted on Unix, with a logged warning).
//! Failures are returned as the human-readable reason of a
//! [`crate::DataDirError`]; nothing here falls back to another directory.
//! The deliberate choices of this check (accepted Administrators owner,
//! followed symlinks, ignored deny ACEs, English reasons) are recorded in
//! ADR 0169.

use std::path::Path;

#[cfg(unix)]
mod acl;

/// Result of a successful data directory check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct DirTrust {
    /// Unix only: the directory is group-writable. Accepted (per-user groups
    /// with umask 002), but logged once as a warning after logging starts.
    pub group_writable: bool,
}

#[cfg(unix)]
const REASON_POINTER_FILE_MODIFIABLE: &str = "the pointer file can be modified by other users";
const REASON_POINTER_FILE_NOT_REGULAR: &str = "the pointer file is not a regular file";
const REASON_POINTER_FILE_SYMLINK: &str = "the pointer file is a symbolic link";
/// Windows: any reparse point (link, junction, cloud-sync placeholder,
/// deduplicated file), found on the opened handle.
#[cfg(windows)]
const REASON_POINTER_FILE_REPARSE: &str = "the pointer file is a link or reparse point";
#[cfg(unix)]
const REASON_DIR_NOT_OWNED: &str = "the data directory is not owned by you";
#[cfg(unix)]
const REASON_DIR_MODIFIABLE: &str = "the data directory can be modified by other users";

/// Pure rule for a pointer file on Unix: owned by the current user or root,
/// and neither group- nor world-writable.
#[cfg(unix)]
pub(crate) fn pointer_file_verdict(
    owner_uid: u32,
    mode: u32,
    current_uid: u32,
) -> Result<(), &'static str> {
    if owner_uid != current_uid && owner_uid != 0 {
        return Err("the pointer file is not owned by you or root");
    }
    if mode & 0o022 != 0 {
        return Err(REASON_POINTER_FILE_MODIFIABLE);
    }
    Ok(())
}

/// Pure rule for an existing data directory on Unix: owned by the current
/// user and not world-writable. Group-writable is accepted and reported.
#[cfg(unix)]
pub(crate) fn data_dir_verdict(
    owner_uid: u32,
    mode: u32,
    current_uid: u32,
) -> Result<DirTrust, &'static str> {
    if owner_uid != current_uid {
        return Err(REASON_DIR_NOT_OWNED);
    }
    if mode & 0o002 != 0 {
        return Err(REASON_DIR_MODIFIABLE);
    }
    Ok(DirTrust {
        group_writable: mode & 0o020 != 0,
    })
}

/// Groups whose write access to a root-owned directory is trusted: root's own
/// group everywhere, plus the macOS `admin` group (gid 80), which owns e.g.
/// `/Applications` (root:admin 0775) on a stock system.
#[cfg(unix)]
const fn platform_admin_gids() -> &'static [u32] {
    if cfg!(target_os = "macos") {
        &[0, 80]
    } else {
        &[0]
    }
}

/// Pure rule for one ancestor directory on Unix: owned by the current user or
/// root; not world-writable and not group-writable unless the sticky bit is
/// set (then others cannot rename or remove entries they do not own, as in
/// `/tmp`). The sticky exception never helps a foreign owner (refused by the
/// owner rule first). A root-owned directory that is group-writable only by
/// one of `admin_gids` is trusted (members of that group are administrators).
#[cfg(unix)]
pub(crate) fn ancestor_verdict(
    owner_uid: u32,
    owner_gid: u32,
    mode: u32,
    current_uid: u32,
    admin_gids: &[u32],
) -> Result<(), &'static str> {
    if owner_uid != current_uid && owner_uid != 0 {
        return Err("is not owned by you or root");
    }
    if sticky(mode) {
        return Ok(());
    }
    if mode & 0o002 != 0 {
        return Err("can be modified by other users");
    }
    if mode & 0o020 != 0 && !(owner_uid == 0 && admin_gids.contains(&owner_gid)) {
        return Err("can be modified by other users");
    }
    Ok(())
}

#[cfg(unix)]
fn sticky(mode: u32) -> bool {
    mode & 0o1000 != 0
}

/// Pure rule for a symbolic link followed on the way to a trusted path (Unix):
/// owned by the current user or root. A link owned by anyone else (e.g. one
/// left in a sticky directory such as `/tmp`) could be repointed by its owner
/// after the check. The holder directory is trusted separately, so its owner
/// (the current user or root) is covered by this rule.
#[cfg(unix)]
pub(crate) fn link_owner_verdict(link_uid: u32, current_uid: u32) -> Result<(), &'static str> {
    if link_uid != current_uid && link_uid != 0 {
        return Err("is not owned by you or root");
    }
    Ok(())
}

/// A symbolic link followed while resolving a path.
#[cfg(unix)]
struct FollowedLink {
    /// The (resolved) directory that holds the link.
    holder: std::path::PathBuf,
    link: std::path::PathBuf,
    owner_uid: u32,
}

/// Checks the parent chain of `path` (Unix; StrictModes-style): another user
/// who can rename a directory on the way could substitute their own content
/// below it. The path is walked one component at a time like `realpath`
/// (`..` included); the checked directories are the resolved chain **and**
/// every directory (with its own ancestors) that holds a symbolic link on the
/// way, since whoever can write there can repoint the link, and every
/// followed link must be owned by you or root. Returns the resolved path
/// (no symbolic links, no `..`): the caller must use **it**, not `path`, so
/// that the directories the walk backed out of or links it followed are not
/// consulted again. `path` itself (the leaf) is checked by the caller. The
/// reason names the offending directory or link.
#[cfg(unix)]
pub(crate) fn check_ancestors(path: &Path, what: &str) -> Result<std::path::PathBuf, String> {
    let (resolved, links) = walk_path(path).map_err(|e| format!("cannot resolve {what}: {e}"))?;
    let uid = current_uid();
    for link in &links {
        link_owner_verdict(link.owner_uid, uid).map_err(|why| {
            format!(
                "the symbolic link {} on the way to {what} {why}",
                link.link.display()
            )
        })?;
    }
    let chain = links
        .iter()
        .flat_map(|l| l.holder.ancestors())
        .chain(resolved.ancestors().skip(1));
    for dir in chain {
        check_ancestor_dir(dir, what)?;
    }
    Ok(resolved)
}

/// Applies [`ancestor_verdict`] to one directory on the chain of `what`; on
/// Linux it also refuses a write entry in the directory's ACL (not for sticky
/// directories, which are accepted by mode).
#[cfg(unix)]
fn check_ancestor_dir(dir: &Path, what: &str) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(dir).map_err(|e| {
        format!(
            "cannot read the parent directory {} of {what}: {e}",
            dir.display()
        )
    })?;
    let described = format!("the parent directory {} of {what}", dir.display());
    ancestor_verdict(
        meta.uid(),
        meta.gid(),
        meta.mode(),
        current_uid(),
        platform_admin_gids(),
    )
    .map_err(|why| format!("{described} {why}"))?;
    // A sticky directory is accepted by mode regardless of who may write.
    if !sticky(meta.mode()) {
        acl::check_path_acl(dir, &described)?;
    }
    Ok(())
}

/// Resolves `path` component by component. Returns the resolved path and the
/// symbolic links followed on the way.
#[cfg(unix)]
fn walk_path(path: &Path) -> std::io::Result<(std::path::PathBuf, Vec<FollowedLink>)> {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Component, PathBuf};
    const MAX_LINKS: usize = 40;
    let absolute = std::path::absolute(path)?;
    let mut pending: VecDeque<OsString> = VecDeque::new();
    let mut resolved = PathBuf::from("/");
    let mut followed: Vec<FollowedLink> = Vec::new();
    let queue = |pending: &mut VecDeque<OsString>, p: &Path| {
        for c in p.components().rev() {
            match c {
                Component::RootDir => pending.push_front(OsString::from("/")),
                Component::CurDir | Component::Prefix(_) => {}
                Component::ParentDir => pending.push_front(OsString::from("..")),
                Component::Normal(n) => pending.push_front(n.to_owned()),
            }
        }
    };
    queue(&mut pending, &absolute);
    while let Some(name) = pending.pop_front() {
        if name == "/" {
            resolved = PathBuf::from("/");
        } else if name == ".." {
            resolved.pop();
        } else {
            let next = resolved.join(&name);
            let meta = std::fs::symlink_metadata(&next)?;
            if meta.file_type().is_symlink() {
                if followed.len() >= MAX_LINKS {
                    return Err(std::io::Error::other("too many levels of symbolic links"));
                }
                followed.push(FollowedLink {
                    holder: resolved.clone(),
                    link: next.clone(),
                    owner_uid: meta.uid(),
                });
                queue(&mut pending, &std::fs::read_link(&next)?);
            } else {
                resolved = next;
            }
        }
    }
    Ok((resolved, followed))
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: `getuid` has no preconditions and cannot fail.
    #[expect(unsafe_code, reason = "getuid(2) is infallible")]
    let uid = unsafe { libc::getuid() };
    uid
}

/// ACE flag: the entry only applies to children of the folder, not to the
/// folder itself.
#[cfg(any(windows, test))]
const ACE_INHERIT_ONLY: u8 = 0x08;

/// Which Windows rule applies to a folder.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DaclRule {
    /// The data directory or the pointer file itself: any write right counts.
    Leaf,
    /// A folder on the way to it: only rights that let another user replace
    /// or take over the entries below count (delete the folder or one of its
    /// children, change the DACL or owner, generic write/all). "Create
    /// files/folders" (e.g. Users on `C:\`) does not touch existing entries.
    /// Inherit-only entries do not apply to the folder itself; what they
    /// grant on the next folder down shows in that folder's own DACL, which is
    /// checked too.
    Ancestor,
}

/// Pure rule for one allow ACE of a folder's DACL held by a broad principal:
/// whether it makes the folder untrusted under `rule`. `mask` is the ACE's
/// access mask, `ace_flags` its flags byte.
#[cfg(any(windows, test))]
pub(crate) fn broad_allow_ace_refuses(rule: DaclRule, ace_flags: u8, mask: u32) -> bool {
    const FILE_WRITE_DATA: u32 = 0x0002;
    const FILE_APPEND_DATA: u32 = 0x0004;
    const FILE_DELETE_CHILD: u32 = 0x0040;
    const DELETE: u32 = 0x0001_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const WRITE_OWNER: u32 = 0x0008_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    let replace =
        FILE_DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_WRITE | GENERIC_ALL;
    match rule {
        DaclRule::Leaf => mask & (replace | FILE_WRITE_DATA | FILE_APPEND_DATA) != 0,
        DaclRule::Ancestor => ace_flags & ACE_INHERIT_ONLY == 0 && mask & replace != 0,
    }
}

/// A reparse point (symbolic link or junction) followed while resolving a
/// path (Windows).
#[cfg(windows)]
struct FollowedLink {
    /// The (resolved) folder that holds the link.
    holder: std::path::PathBuf,
    link: std::path::PathBuf,
}

/// Checks the parent chain of `path` (Windows), like the Unix variant: the
/// path is walked one component at a time (`..` backs out of the resolved
/// folder); a reparse point on the way is resolved with `read_link` and the
/// components of its target are walked too (links nested in it included), the
/// folder holding it is checked with its own ancestors (whoever can write
/// there can replace the link), and the link itself must be owned by you or a
/// system principal. A reparse point that is not a link (cloud placeholder,
/// anything `read_link` cannot resolve) is refused. A volume mount point is
/// not refused: `read_link` follows it to `\\?\Volume{GUID}\`, and that
/// path is walked and judged like any other.
/// Every folder of the resolved chain is judged with `DaclRule::Ancestor`.
/// Any failure to resolve, open or read is a refusal. Returns the resolved
/// path, which the caller must use; `path` itself (the leaf) is checked by
/// the caller. The reason names the offending folder.
#[cfg(windows)]
pub(crate) fn check_ancestors(path: &Path, what: &str) -> Result<std::path::PathBuf, String> {
    let (resolved, links) = walk_path(path).map_err(|e| format!("cannot resolve {what}: {e}"))?;
    for link in &links {
        windows_dacl::check_link_owner(&link.link).map_err(|r| {
            r.replace(
                "{what}",
                &format!("the link {} on the way to {what}", link.link.display()),
            )
        })?;
    }
    let chain = links
        .iter()
        .flat_map(|l| l.holder.ancestors())
        .chain(resolved.ancestors().skip(1));
    for dir in chain {
        windows_dacl::check_trusted_ancestor(dir).map_err(|r| {
            r.replace(
                "{what}",
                &format!("the parent directory {} of {what}", dir.display()),
            )
        })?;
    }
    Ok(resolved)
}

/// Resolves `path` component by component. Returns the resolved path and the
/// reparse points followed on the way.
#[cfg(windows)]
fn walk_path(path: &Path) -> std::io::Result<(std::path::PathBuf, Vec<FollowedLink>)> {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, PathBuf};
    const MAX_LINKS: usize = 40;
    enum Step {
        Prefix(OsString),
        Root,
        Parent,
        Name(OsString),
    }
    let absolute = std::path::absolute(path)?;
    let mut pending: VecDeque<Step> = VecDeque::new();
    let mut resolved = PathBuf::new();
    let mut followed: Vec<FollowedLink> = Vec::new();
    let queue = |pending: &mut VecDeque<Step>, p: &Path| {
        for c in p.components().rev() {
            match c {
                Component::Prefix(x) => pending.push_front(Step::Prefix(x.as_os_str().to_owned())),
                Component::RootDir => pending.push_front(Step::Root),
                Component::CurDir => {}
                Component::ParentDir => pending.push_front(Step::Parent),
                Component::Normal(n) => pending.push_front(Step::Name(n.to_owned())),
            }
        }
    };
    queue(&mut pending, &absolute);
    while let Some(step) = pending.pop_front() {
        match step {
            Step::Prefix(p) => resolved = PathBuf::from(p),
            Step::Root => resolved.push("\\"),
            Step::Parent => {
                resolved.pop();
            }
            Step::Name(name) => {
                // Win32 path normalisation drops a trailing space or dot, so
                // `evil.` would be opened as `evil` here but used verbatim
                // later; refuse such a name (also in a link target).
                if name
                    .encode_wide()
                    .last()
                    .is_some_and(|c| c == u16::from(b' ') || c == u16::from(b'.'))
                {
                    return Err(std::io::Error::other(format!(
                        "the path component {} ends in a space or a dot",
                        name.to_string_lossy()
                    )));
                }
                let next = resolved.join(name);
                let meta = std::fs::symlink_metadata(&next)?;
                if meta.file_attributes() & windows_dacl::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    if followed.len() >= MAX_LINKS {
                        return Err(std::io::Error::other("too many levels of links"));
                    }
                    followed.push(FollowedLink {
                        holder: resolved.clone(),
                        link: next.clone(),
                    });
                    // Like Unix: the target's own components are walked too,
                    // so links nested inside it are recorded and checked. A
                    // relative target is resolved against the holder
                    // (`resolved`). A reparse point that is not a link
                    // (`read_link` fails) cannot be resolved: a refusal.
                    let target = strip_verbatim_disk(std::fs::read_link(&next)?);
                    queue(&mut pending, &target);
                } else {
                    resolved = next;
                }
            }
        }
    }
    Ok((resolved, followed))
}

/// `\\?\C:\x` -> `C:\x` (the form `read_link` returns); other forms unchanged.
#[cfg(windows)]
fn strip_verbatim_disk(path: std::path::PathBuf) -> std::path::PathBuf {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(p)) = path.components().next() else {
        return path;
    };
    let Prefix::VerbatimDisk(letter) = p.kind() else {
        return path;
    };
    let rest: std::path::PathBuf = path.components().skip(1).collect();
    let mut out = std::path::PathBuf::from(format!("{}:", char::from(letter)));
    out.push(rest);
    out
}

/// Reads the pointer file after checking it. `Ok(None)` when it does not
/// exist. A symbolic link or anything else that is not a regular file (e.g. a
/// FIFO, which would block the start-up) is refused. On Unix the checks run
/// on the opened handle (opened `O_NONBLOCK | O_NOFOLLOW`) so the file cannot
/// be swapped between check and read; on Windows the file is opened with
/// `FILE_FLAG_OPEN_REPARSE_POINT` (a reparse point is refused) and owner and
/// DACL are read from that handle. On Unix and Windows the chain of parent directories is
/// checked first (see [`check_ancestors`]) and the resolved path is the one
/// opened.
pub(crate) fn read_pointer_file(path: &Path) -> Result<Option<String>, String> {
    use std::io::Read;
    let link_meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read the pointer file: {e}")),
    };
    if link_meta.file_type().is_symlink() {
        return Err(REASON_POINTER_FILE_SYMLINK.to_owned());
    }
    if !link_meta.file_type().is_file() {
        return Err(REASON_POINTER_FILE_NOT_REGULAR.to_owned());
    }
    // Unix and Windows: resolve and check the parent chain before opening, then open the
    // resolved path, so what was checked is what is read.
    #[cfg(any(unix, windows))]
    let resolved = check_ancestors(path, "the pointer file")?;
    #[cfg(any(unix, windows))]
    let path = resolved.as_path();
    #[cfg(unix)]
    let link_meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("cannot read the pointer file: {e}"))?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_dacl::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = match options.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read the pointer file: {e}")),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file
            .metadata()
            .map_err(|e| format!("cannot read the pointer file: {e}"))?;
        if !meta.is_file() {
            return Err(REASON_POINTER_FILE_NOT_REGULAR.to_owned());
        }
        if meta.dev() != link_meta.dev() || meta.ino() != link_meta.ino() {
            return Err(REASON_POINTER_FILE_MODIFIABLE.to_owned());
        }
        pointer_file_verdict(meta.uid(), meta.mode(), current_uid()).map_err(str::to_owned)?;
        acl::check_file_acl(&file, "the pointer file")?;
    }
    #[cfg(windows)]
    windows_dacl::check_opened_pointer_file(&file)?;
    let mut content = String::new();
    file.read_to_string(&mut content)
        .map_err(|e| format!("cannot read the pointer file: {e}"))?;
    Ok(Some(content))
}

/// Checks an existing data directory (following a symbolic link to its
/// target, which is what the app will use). On Unix and Windows its parent
/// chain is checked too (see [`check_ancestors`]). Returns the trust level and
/// the path to use: on Unix and Windows the resolved one (no links, no `..`),
/// elsewhere `path` unchanged.
pub(crate) fn check_data_dir(path: &Path) -> Result<(std::path::PathBuf, DirTrust), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let resolved = check_ancestors(path, "the data directory")?;
        let meta =
            std::fs::symlink_metadata(&resolved).map_err(|e| format!("cannot read it: {e}"))?;
        let trust =
            data_dir_verdict(meta.uid(), meta.mode(), current_uid()).map_err(str::to_owned)?;
        acl::check_path_acl(
            &resolved,
            &format!("the data directory {}", resolved.display()),
        )?;
        Ok((resolved, trust))
    }
    #[cfg(windows)]
    {
        let resolved = check_ancestors(path, "the data directory")?;
        windows_dacl::check_trusted_dir(&resolved)
            .map_err(|r| r.replace("{what}", "the data directory"))?;
        Ok((resolved, DirTrust::default()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok((path.to_path_buf(), DirTrust::default()))
    }
}

/// Creates the data directory (and missing parents) and returns whether the
/// leaf was new. A leaf the app creates itself is owner-only: 0700 on
/// Linux/macOS, and on Windows created atomically with a protected
/// owner-only DACL, because a leaf created with its parent's inherited ACL
/// would let another user plant an entry before the ACL is replaced. On Unix
/// missing parents are created 0700 too, and only after the existing part of
/// the chain passed the ancestor check; on Windows parents keep the inherited
/// ACL. On Unix every directory this call creates is created 0700 by
/// `mkdir` itself (never with the umask mode, also when the leaf vanishes or
/// appears while the chain is scanned), and a new leaf that cannot be
/// restricted is removed again. Existing
/// parents keep their mode or ACL; an existing leaf is left as it is (the caller
/// checks it with `check_data_dir`). The error is the reason text for
/// `DataDirError`.
pub(crate) fn create_data_dir(path: &Path) -> Result<bool, String> {
    #[cfg(windows)]
    {
        if path.exists() {
            std::fs::create_dir_all(path).map_err(|e| format!("cannot create it: {e}"))?;
            return Ok(false);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("cannot create it: {e}"))?;
        }
        windows_dacl::create_owner_only_dir(path)
            .map_err(|e| format!("cannot create it as owner-only: {e}"))?;
        Ok(true)
    }
    #[cfg(unix)]
    {
        create_owner_only_leaf(path, |leaf| {
            ssh_manager_core::fs_hardening::try_harden_permissions(leaf, 0o700, "data directory")
                .map_err(|e| format!("cannot restrict it to your account: {:?}", e.error_kind))
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        if path.exists() {
            std::fs::create_dir_all(path).map_err(|e| format!("cannot create it: {e}"))?;
            return Ok(false);
        }
        std::fs::create_dir_all(path).map_err(|e| format!("cannot create it: {e}"))?;
        ssh_manager_core::fs_hardening::try_harden_permissions(path, 0o700, "data directory")
            .map_err(|e| format!("cannot restrict it to your account: {:?}", e.error_kind))?;
        Ok(true)
    }
}

/// Unix: creates the missing components of `path`, then runs `restrict` on the
/// leaf this call created. The leaf is created 0700 already; if `restrict`
/// fails it is removed again (best effort, `remove_dir` only succeeds on an
/// empty directory) so a failed start does not leave a directory behind that
/// was not verified as owner-only. Created parents stay, they are 0700
/// already. A leaf that already existed (or appeared before the scan) was not
/// created by this call: it is neither restricted nor removed and the result
/// is `Ok(false)`. `Ok(true)` means the leaf was new.
#[cfg(unix)]
fn create_owner_only_leaf(
    path: &Path,
    restrict: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<bool, String> {
    let Some(leaf) = create_missing_dirs_owner_only(path)? else {
        return Ok(false);
    };
    if let Err(e) = restrict(&leaf) {
        let _ = std::fs::remove_dir(&leaf);
        return Err(e);
    }
    Ok(true)
}

/// Unix: creates the missing components of `path` (parents and leaf), each
/// with mode 0700 so the process umask cannot make them group- or
/// world-writable. The existing part of the chain (the deepest existing
/// ancestor, itself included, plus its own ancestors) is checked like
/// `check_ancestors` does **before** the first component is created; if it is
/// refused nothing is created. Existing directories keep their mode. Returns the
/// resolved path of the leaf if this call created it, `None` if every component
/// already existed.
#[cfg(unix)]
fn create_missing_dirs_owner_only(path: &Path) -> Result<Option<std::path::PathBuf>, String> {
    create_missing_dirs_owner_only_with(path, &mut || {})
}

/// As `create_missing_dirs_owner_only`; `after_scan` runs after each scan of
/// the chain and before anything is created or the leaf is checked (a seam for
/// tests of the scan-to-create window). If every component was found but the
/// leaf is gone when it is checked, the chain is scanned again (at most
/// `SCAN_ATTEMPTS` times), so a leaf is only ever created by the exclusive
/// 0700 `mkdir`. A leaf that appears after a scan that found it missing makes
/// that `mkdir` fail with `AlreadyExists`: the call is refused, the leaf is
/// not touched. The same holds for a parent that appears after the scan.
/// A leaf that is a link to a missing target is refused at once (nothing is
/// created, no rescan).
#[cfg(unix)]
fn create_missing_dirs_owner_only_with(
    path: &Path,
    after_scan: &mut dyn FnMut(),
) -> Result<Option<std::path::PathBuf>, String> {
    const SCAN_ATTEMPTS: usize = 3;
    for _ in 0..SCAN_ATTEMPTS {
        match scan_and_create_owner_only(path, after_scan)? {
            ScanOutcome::Created(leaf) => return Ok(Some(leaf)),
            ScanOutcome::Existed => return Ok(None),
            ScanOutcome::Vanished => {}
        }
    }
    Err("cannot create it: the folder keeps changing while it is checked".to_owned())
}

/// Result of one scan-and-create pass.
#[cfg(unix)]
enum ScanOutcome {
    /// The pass created the leaf; its resolved path.
    Created(std::path::PathBuf),
    /// Every component already existed.
    Existed,
    /// The scan is out of date (the leaf vanished, or something appeared where
    /// the scan saw nothing): scan again.
    Vanished,
}

/// Decides what a leaf means whose `metadata` (link followed) said "not found",
/// given the result of `symlink_metadata` taken right after. The link reason
/// is only given for a target confirmed from the link that was actually
/// observed: `read_target` reads that link's target (it fails if the entry is
/// no longer a link) and `follow` looks the target up; only NotFound there
/// makes the link dangling. An entry that appeared or vanished in between, a
/// link replaced by something else, or a link whose target appeared means the
/// scan is out of date: rescan.
#[cfg(unix)]
fn classify_leaf_after_not_found(
    lstat: std::io::Result<std::fs::Metadata>,
    read_target: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
    follow: impl FnOnce(&Path) -> std::io::Result<std::fs::Metadata>,
) -> Result<ScanOutcome, String> {
    use std::io::ErrorKind;
    match lstat {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(ScanOutcome::Vanished),
        Ok(m) if m.file_type().is_symlink() => match read_target() {
            // Gone, or no longer a link (`InvalidInput`): out of date.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidInput) => {
                Ok(ScanOutcome::Vanished)
            }
            Err(e) => Err(format!("cannot create it: {e}")),
            Ok(target) => match follow(&target) {
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    Err("cannot create it: it is a link to a folder that does not exist".to_owned())
                }
                Err(e) => Err(format!("cannot create it: {e}")),
                Ok(_) => Ok(ScanOutcome::Vanished),
            },
        },
        Ok(_) => Ok(ScanOutcome::Vanished),
        Err(e) => Err(format!("cannot create it: {e}")),
    }
}

/// One scan-and-create pass.
#[cfg(unix)]
fn scan_and_create_owner_only(
    path: &Path,
    after_scan: &mut dyn FnMut(),
) -> Result<ScanOutcome, String> {
    use std::os::unix::fs::DirBuilderExt;
    use std::path::PathBuf;
    let absolute = std::path::absolute(path).map_err(|e| format!("cannot create it: {e}"))?;
    let comps: Vec<_> = absolute.components().collect();
    let existing_len = (1..=comps.len())
        .rev()
        .find(|&n| std::fs::symlink_metadata(comps[..n].iter().collect::<PathBuf>()).is_ok())
        .unwrap_or(0);
    let prefix: PathBuf = comps[..existing_len].iter().collect();
    let missing = &comps[existing_len..];
    after_scan();
    if missing.is_empty() {
        // Nothing to create; only refuse an existing non-directory. The caller
        // checks the existing leaf itself. A leaf that vanished since the scan
        // is never created here (that would use the umask mode): rescan.
        // Use the leaf rebuilt from the scanned components, not the raw input:
        // both calls must look at the very path the scan found.
        let leaf: PathBuf = comps.iter().collect();
        return match std::fs::metadata(&leaf) {
            Ok(m) if m.is_dir() => Ok(ScanOutcome::Existed),
            Ok(_) => Err("cannot create it: it exists and is not a folder".to_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Gone entirely: rescan. A link whose target is missing is
                // still there and nothing will change: refuse, create nothing.
                // Anything else that is there now appeared after the check
                // above: rescan, never report it as a link.
                classify_leaf_after_not_found(
                    std::fs::symlink_metadata(&leaf),
                    || std::fs::read_link(&leaf),
                    // A relative target is relative to the link's folder.
                    |target| std::fs::metadata(leaf.parent().unwrap_or(Path::new("")).join(target)),
                )
            }
            Err(e) => Err(format!("cannot create it: {e}")),
        };
    }
    if missing
        .iter()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        // Report it only if the first missing component is still missing; if
        // it appeared since the scan, the scan is out of date: rescan.
        let first_missing: PathBuf = comps[..=existing_len].iter().collect();
        return match std::fs::symlink_metadata(&first_missing) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err("cannot create it: a \"..\" follows a folder that does not exist".to_owned())
            }
            Err(e) => Err(format!("cannot create it: {e}")),
            Ok(_) => Ok(ScanOutcome::Vanished),
        };
    }
    let what = "the data directory";
    let mut dir = check_ancestors(&prefix, what)?;
    check_ancestor_dir(&dir, what)?;
    for component in missing {
        dir.push(component);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("cannot create it: {e}"))?;
    }
    Ok(ScanOutcome::Created(dir))
}

/// Windows: the owner must be the current user (or Administrators, SYSTEM,
/// TrustedInstaller), and the DACL must not grant write,
/// modify, delete or ownership rights to Everyone, Authenticated Users,
/// BUILTIN\Users, Guests, Anonymous or INTERACTIVE (the folders on the way
/// to them get the narrower [`DaclRule::Ancestor`]). A missing DACL (full
/// access for everyone) is refused too. The owner matters because an owner can always
/// rewrite the DACL, and another user could create the file or directory
/// with a narrow DACL that names no broad group. The pointer file and the
/// data directory are read from the opened handle (no path race for the
/// check itself; the app later uses the directory by path). Ancestors and
/// the data directory are opened without following reparse points, and one
/// found there after the walk is refused; links are opened as themselves and
/// judged by their owner only.
/// The accepted owners and the ignored deny ACEs are explained in ADR 0169,
/// the parent-chain walk in ADR 0170.
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 security API calls")]
pub(crate) mod windows_dacl {
    use super::{broad_allow_ace_refuses, DaclRule};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSidToSidW, GetSecurityInfo, SetEntriesInAclW, EXPLICIT_ACCESS_W,
        NO_MULTIPLE_TRUSTEE, SET_ACCESS, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER,
        TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        CreateWellKnownSid, EqualSid, GetAce, GetTokenInformation, InitializeSecurityDescriptor,
        SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TokenUser, WinAnonymousSid,
        WinAuthenticatedUserSid, WinBuiltinAdministratorsSid, WinBuiltinGuestsSid,
        WinBuiltinUsersSid, WinInteractiveSid, WinLocalSystemSid, WinWorldSid, ACL,
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE, SE_DACL_PROTECTED,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    use windows_sys::Win32::System::SystemServices::SECURITY_DESCRIPTOR_REVISION;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// SID of NT SERVICE\TrustedInstaller.
    const TRUSTED_INSTALLER_SID: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_ALLOWED_OBJECT_ACE_TYPE: u8 = 5;
    const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 9;
    const ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE: u8 = 11;
    const ACE_OBJECT_TYPE_PRESENT: u32 = 0x1;
    const ACE_INHERITED_OBJECT_TYPE_PRESENT: u32 = 0x2;
    const GUID_SIZE: usize = 16;
    /// `FILE_FLAG_OPEN_REPARSE_POINT`: open a reparse point itself, do not follow it.
    pub(super) const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    pub(super) const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const READ_CONTROL: u32 = 0x0002_0000;
    const FILE_READ_ATTRIBUTES: u32 = 0x0080;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const FILE_SHARE_DELETE: u32 = 0x4;
    /// Revision, sub-authority count and the 6-byte identifier authority.
    const SID_HEADER: usize = 8;
    const SID_SUB_AUTHORITY_SIZE: usize = 4;
    const SID_MAX_SUB_AUTHORITIES: usize = 15;
    /// Header (4) + access mask (4).
    const ACE_FIXED_PART: usize = 8;
    /// `FILE_ALL_ACCESS` (full control).
    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;

    /// Well-known principals that must not hold modifying rights: Everyone
    /// (S-1-1-0), Authenticated Users (S-1-5-11), BUILTIN\Users, Guests,
    /// Anonymous and INTERACTIVE (S-1-5-4).
    pub(crate) const BROAD_SID_KINDS: [i32; 6] = [
        WinWorldSid,
        WinAuthenticatedUserSid,
        WinBuiltinUsersSid,
        WinBuiltinGuestsSid,
        WinAnonymousSid,
        WinInteractiveSid,
    ];

    /// Pure rule for the owner: the current token user, or Administrators,
    /// SYSTEM or TrustedInstaller (an elevated process creates files owned by
    /// Administrators; those principals can change any ACL anyway).
    pub(crate) fn owner_verdict(
        owner_is_current_user: bool,
        owner_is_system_principal: bool,
    ) -> Result<(), &'static str> {
        if owner_is_current_user || owner_is_system_principal {
            Ok(())
        } else {
            Err("{what} is not owned by you")
        }
    }

    /// Byte offset of the SID inside an access-allowed ACE of the given type,
    /// or `None` for ACE types that grant nothing (deny, audit, ...).
    /// `object_flags` is the flags field of an object ACE (read at offset 8).
    /// Plain (0) and callback (9) ACEs carry the SID right after the mask;
    /// object ACEs (5, 11) carry flags and up to two GUIDs first.
    pub(crate) fn allow_ace_sid_offset(ace_type: u8, object_flags: u32) -> Option<usize> {
        match ace_type {
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE => Some(ACE_FIXED_PART),
            ACCESS_ALLOWED_OBJECT_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE => {
                let mut offset = ACE_FIXED_PART + 4;
                if object_flags & ACE_OBJECT_TYPE_PRESENT != 0 {
                    offset += GUID_SIZE;
                }
                if object_flags & ACE_INHERITED_OBJECT_TYPE_PRESENT != 0 {
                    offset += GUID_SIZE;
                }
                Some(offset)
            }
            _ => None,
        }
    }

    /// Whether a SID starting at `sid_offset` lies completely within `ace`
    /// (the whole ACE, `AceSize` bytes). The SID's own header (revision,
    /// sub-authority count at byte 1) must be inside the ACE before its
    /// length can be read; then the whole SID must fit.
    pub(crate) fn sid_fits_in_ace(ace: &[u8], sid_offset: usize) -> bool {
        let Some(header_end) = sid_offset.checked_add(2) else {
            return false;
        };
        if header_end > ace.len() {
            return false;
        }
        let count = usize::from(ace[sid_offset + 1]);
        if count > SID_MAX_SUB_AUTHORITIES {
            return false;
        }
        let sid_len = SID_HEADER + count * SID_SUB_AUTHORITY_SIZE;
        sid_offset
            .checked_add(sid_len)
            .is_some_and(|end| end <= ace.len())
    }

    /// Frees the security descriptor returned by `GetSecurityInfo`.
    struct Descriptor(PSECURITY_DESCRIPTOR);
    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by `GetSecurityInfo`, freed exactly once.
            unsafe { LocalFree(self.0) };
        }
    }

    /// Frees a SID allocated by `ConvertStringSidToSidW`.
    struct LocalSid(PSID);
    impl Drop for LocalSid {
        fn drop(&mut self) {
            // SAFETY: allocated by `ConvertStringSidToSidW`, freed exactly once.
            unsafe { LocalFree(self.0) };
        }
    }

    fn well_known_sid(kind: i32) -> Result<Vec<u8>, String> {
        let mut sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut size = sid.len() as u32;
        // SAFETY: `sid` has `size` bytes.
        let ok = unsafe {
            CreateWellKnownSid(
                kind,
                std::ptr::null_mut(),
                sid.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if ok == 0 {
            return Err("cannot read the permissions of {what}".to_owned());
        }
        Ok(sid)
    }

    fn sid_eq(a: PSID, b: &[u8]) -> bool {
        // SAFETY: both pointers are valid SIDs.
        unsafe { EqualSid(a, b.as_ptr() as PSID) != 0 }
    }

    /// Runs `f` with the SID of the user of the current process token.
    fn with_current_user_sid<T>(f: impl FnOnce(PSID) -> T) -> Result<T, String> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: out-pointer is a valid local.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err("cannot read the permissions of {what}".to_owned());
        }
        let mut needed = 0u32;
        // SAFETY: a zero-length query only reports the needed size.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
        // `u64` elements keep the buffer aligned for `TOKEN_USER`.
        let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        // SAFETY: `buf` has at least `needed` bytes.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        };
        // SAFETY: `token` was opened above and is closed once.
        unsafe { CloseHandle(token) };
        if ok == 0 {
            return Err("cannot read the permissions of {what}".to_owned());
        }
        // SAFETY: on success the buffer starts with a `TOKEN_USER`.
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        Ok(f(sid))
    }

    fn owner_is_system_principal(owner: PSID) -> Result<bool, String> {
        for kind in [WinBuiltinAdministratorsSid, WinLocalSystemSid] {
            if sid_eq(owner, &well_known_sid(kind)?) {
                return Ok(true);
            }
        }
        let wide: Vec<u16> = TRUSTED_INSTALLER_SID
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sid: PSID = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated; out-pointer is a valid local.
        if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) } == 0 {
            return Err("cannot read the permissions of {what}".to_owned());
        }
        let sid = LocalSid(sid);
        // SAFETY: both pointers are valid SIDs.
        Ok(unsafe { EqualSid(owner, sid.0) } != 0)
    }

    /// Opens the (already resolved) data directory itself, not following a
    /// reparse point, with `FILE_FLAG_BACKUP_SEMANTICS` and judges owner and
    /// DACL on that handle, so the object that was opened is the object that
    /// is judged. A reparse point (e.g. a junction swapped in after the walk)
    /// is refused. Any failure to open or read is a refusal. `{what}` in the
    /// error is replaced by the caller ("the data directory").
    pub(super) fn check_trusted_dir(path: &Path) -> Result<(), String> {
        let dir = open_folder_no_follow(path)?;
        check_trusted_handle(&dir, DaclRule::Leaf)
    }

    /// A folder on the way to the data directory or pointer file, judged
    /// with the ancestor rule (same owner rule and broad principals as the
    /// leaf, see [`DaclRule::Ancestor`]). `{what}` in the error is replaced by
    /// the caller.
    pub(super) fn check_trusted_ancestor(path: &Path) -> Result<(), String> {
        open_folder_no_follow(path).and_then(|dir| check_trusted_handle(&dir, DaclRule::Ancestor))
    }

    /// Opens a folder of the resolved chain without following a reparse
    /// point and refuses one: the walk resolved every link, so a reparse
    /// point here was put there after it, and judging its target instead of
    /// the folder would check the wrong object.
    fn open_folder_no_follow(path: &Path) -> Result<std::fs::File, String> {
        use std::os::windows::fs::MetadataExt;
        let dir = open_for_reading_security_no_follow(path)?;
        let meta = dir
            .metadata()
            .map_err(|e| format!("cannot read the permissions of {{what}}: {e}"))?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("{what} changed while it was checked (it is a link now)".to_owned());
        }
        Ok(dir)
    }

    /// A reparse point followed on the way: opened itself (not its target)
    /// and its owner must be the current user or a system principal, since
    /// its owner can remove and re-create it after the check.
    pub(super) fn check_link_owner(path: &Path) -> Result<(), String> {
        let link = open_for_reading_security_no_follow(path)?;
        let info = read_security_info(&link, OWNER_SECURITY_INFORMATION)?;
        judge_owner(info.owner)
    }

    /// Opens `path` for reading its security descriptor and attributes
    /// without following a reparse point (the link or folder itself).
    fn open_for_reading_security_no_follow(path: &Path) -> Result<std::fs::File, String> {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| format!("cannot open {{what}}: {e}"))
    }

    /// The checks on the opened pointer file: not a reparse point (any kind,
    /// including cloud placeholders), a regular file, and owner and DACL
    /// trusted. Takes the opened `File` so tests can hand it a link opened
    /// with `FILE_FLAG_OPEN_REPARSE_POINT`.
    pub(super) fn check_opened_pointer_file(file: &std::fs::File) -> Result<(), String> {
        use std::os::windows::fs::MetadataExt;
        let meta = file
            .metadata()
            .map_err(|e| format!("cannot read the pointer file: {e}"))?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(super::REASON_POINTER_FILE_REPARSE.to_owned());
        }
        if !meta.is_file() {
            return Err(super::REASON_POINTER_FILE_NOT_REGULAR.to_owned());
        }
        check_trusted_handle(file, DaclRule::Leaf)
            .map_err(|r| r.replace("{what}", "the pointer file"))
    }

    /// Reads owner and DACL from the opened handle, so the object that was
    /// opened is the object that is judged.
    pub(super) fn check_trusted_handle(file: &std::fs::File, rule: DaclRule) -> Result<(), String> {
        let info =
            read_security_info(file, DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION)?;
        judge(info.owner, info.dacl, rule)
    }

    /// Owner and DACL pointers into a descriptor that `_guard` keeps alive;
    /// `dacl` is only set when `DACL_SECURITY_INFORMATION` was asked for.
    struct SecurityInfo {
        owner: PSID,
        dacl: *mut ACL,
        _guard: Descriptor,
    }

    /// Reads the requested parts of the security descriptor from the opened
    /// handle, so the object that was opened is the object that is judged.
    fn read_security_info(file: &std::fs::File, which: u32) -> Result<SecurityInfo, String> {
        let mut owner: PSID = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: the handle stays open for the call (borrowed from `file`);
        // out-pointers are valid locals.
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle() as HANDLE,
                SE_FILE_OBJECT,
                which,
                &mut owner,
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!(
                "cannot read the permissions of {{what}} (error {status})"
            ));
        }
        Ok(SecurityInfo {
            owner,
            dacl,
            _guard: Descriptor(descriptor),
        })
    }

    /// The owner rule on the owner SID of an object.
    fn judge_owner(owner: PSID) -> Result<(), String> {
        if owner.is_null() {
            return Err("{what} is not owned by you".to_owned());
        }
        let is_current = with_current_user_sid(|me| sid_eq_ptr(owner, me))?;
        let is_system = if is_current {
            false
        } else {
            owner_is_system_principal(owner)?
        };
        owner_verdict(is_current, is_system).map_err(str::to_owned)
    }

    /// Applies the owner and DACL rules; `owner` and `dacl` point into a
    /// descriptor that the caller keeps alive.
    fn judge(owner: PSID, dacl: *mut ACL, rule: DaclRule) -> Result<(), String> {
        judge_owner(owner)?;
        if dacl.is_null() {
            return Err("{what} can be modified by other users".to_owned());
        }
        let mut broad: Vec<Vec<u8>> = Vec::new();
        for kind in BROAD_SID_KINDS {
            broad.push(well_known_sid(kind)?);
        }
        // SAFETY: `dacl` is non-null and points into the live descriptor.
        let count = unsafe { (*dacl).AceCount };
        for index in 0..u32::from(count) {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            // SAFETY: `index < AceCount`.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                return Err("cannot read the permissions of {what}".to_owned());
            }
            let ace = ace.cast::<u8>().cast_const();
            // SAFETY: every ACE starts with a 4-byte header (type, flags,
            // size); the size is checked before reading further.
            let (kind, size) = unsafe {
                (
                    ace.read(),
                    usize::from(ace.add(2).cast::<u16>().read_unaligned()),
                )
            };
            if size < ACE_FIXED_PART {
                return Err("cannot read the permissions of {what}".to_owned());
            }
            // SAFETY: `size >= 8`, so the mask is inside the ACE.
            let mask = unsafe { ace.add(4).cast::<u32>().read_unaligned() };
            let flags = if size >= ACE_FIXED_PART + 4 {
                // SAFETY: inside the ACE (checked by `size`).
                unsafe { ace.add(ACE_FIXED_PART).cast::<u32>().read_unaligned() }
            } else {
                0
            };
            let Some(sid_offset) = allow_ace_sid_offset(kind, flags) else {
                continue;
            };
            // SAFETY: `size >= 8`, so the flags byte (offset 1) is inside.
            let ace_flags = unsafe { ace.add(1).read() };
            if !broad_allow_ace_refuses(rule, ace_flags, mask) {
                continue;
            }
            // A modifying allow ACE whose SID does not fit cannot be judged.
            // SAFETY: `size` is the ACE's own `AceSize`, bytes of the ACL.
            let ace_bytes = unsafe { std::slice::from_raw_parts(ace, size) };
            if !sid_fits_in_ace(ace_bytes, sid_offset) {
                return Err("cannot read the permissions of {what}".to_owned());
            }
            // SAFETY: the whole SID lies inside the ACE (checked above).
            let sid = unsafe { ace.add(sid_offset) }
                .cast_mut()
                .cast::<core::ffi::c_void>();
            if broad.iter().any(|b| sid_eq(sid, b)) {
                return Err("{what} can be modified by other users".to_owned());
            }
        }
        Ok(())
    }

    /// Creates the directory with a protected DACL (no inherited entries)
    /// that grants full control to the current user only, inherited by
    /// everything created inside. The descriptor is passed to
    /// `CreateDirectoryW`, so there is no moment at which the directory
    /// carries its parent's ACL and another user could plant an entry in it.
    pub(super) fn create_owner_only_dir(path: &Path) -> Result<(), String> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        with_current_user_sid(|me| {
            let access = EXPLICIT_ACCESS_W {
                grfAccessPermissions: FILE_ALL_ACCESS,
                grfAccessMode: SET_ACCESS,
                grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                Trustee: TRUSTEE_W {
                    pMultipleTrustee: std::ptr::null_mut(),
                    MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_USER,
                    ptstrName: me.cast(),
                },
            };
            let mut acl: *mut ACL = std::ptr::null_mut();
            // SAFETY: one valid entry; `me` outlives the call; out-pointer is
            // a valid local.
            let status = unsafe { SetEntriesInAclW(1, &access, std::ptr::null(), &mut acl) };
            if status != ERROR_SUCCESS || acl.is_null() {
                return Err(format!("cannot build the access list (error {status})"));
            }
            let acl = LocalAcl(acl);
            // SAFETY: an all-zero `SECURITY_DESCRIPTOR` is a valid buffer for
            // `InitializeSecurityDescriptor`, which fills it in.
            let mut descriptor: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
            let descriptor_ptr: PSECURITY_DESCRIPTOR = (&raw mut descriptor).cast();
            // SAFETY: `descriptor_ptr` points to a live descriptor-sized
            // buffer; `acl.0` is a valid ACL that outlives the
            // `CreateDirectoryW` call below.
            let prepared = unsafe {
                InitializeSecurityDescriptor(descriptor_ptr, SECURITY_DESCRIPTOR_REVISION) != 0
                    && SetSecurityDescriptorDacl(descriptor_ptr, 1, acl.0, 0) != 0
                    && SetSecurityDescriptorControl(
                        descriptor_ptr,
                        SE_DACL_PROTECTED,
                        SE_DACL_PROTECTED,
                    ) != 0
            };
            if !prepared {
                return Err("cannot build the security descriptor".to_owned());
            }
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor_ptr,
                bInheritHandle: 0,
            };
            // SAFETY: `wide` is NUL-terminated; `attributes` points to the
            // live descriptor.
            if unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) } == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            Ok(())
        })
        .map_err(|_| "cannot read the current user".to_owned())?
    }

    /// Frees an ACL allocated by `SetEntriesInAclW`.
    struct LocalAcl(*mut ACL);
    impl Drop for LocalAcl {
        fn drop(&mut self) {
            // SAFETY: allocated by `SetEntriesInAclW`, freed exactly once.
            unsafe { LocalFree(self.0.cast()) };
        }
    }

    fn sid_eq_ptr(a: PSID, b: PSID) -> bool {
        // SAFETY: both pointers are valid SIDs.
        unsafe { EqualSid(a, b) != 0 }
    }
}

#[cfg(test)]
mod tests;
