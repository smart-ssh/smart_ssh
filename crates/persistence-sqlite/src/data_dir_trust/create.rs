//! Unix: creating a missing data directory (and its missing parents) owner-only,
//! after the existing part of the chain passed the ancestor check (Spec 0115,
//! ADR 0170).

use super::{check_ancestor_dir, check_ancestors};
use std::path::Path;

/// Unix: creates the missing components of `path`, then runs `restrict` on the
/// leaf this call created. The leaf is created 0700 already; if `restrict`
/// fails it is removed again (best effort, `remove_dir` only succeeds on an
/// empty directory) so a failed start does not leave a directory behind that
/// was not verified as owner-only. Created parents stay, they are 0700
/// already. A leaf that already existed (or appeared before the scan) was not
/// created by this call: it is neither restricted nor removed and the result
/// is `Ok(false)`. `Ok(true)` means the leaf was new.
#[cfg(unix)]
pub(super) fn create_owner_only_leaf(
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
pub(super) fn create_missing_dirs_owner_only_with(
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
pub(super) enum ScanOutcome {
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
pub(super) fn classify_leaf_after_not_found(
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
