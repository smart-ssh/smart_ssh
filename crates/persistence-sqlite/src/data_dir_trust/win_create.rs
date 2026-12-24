//! Windows: the check of the existing part of the chain before the app
//! creates the missing folders (Spec 0115, ADR 0170).

use super::{check_ancestors, windows_dacl};
use std::path::{Component, Path, PathBuf};

/// Checks the deepest existing folder of `path` and its ancestors before
/// anything is created, and returns `path` re-rooted at that folder's
/// resolved path, so the missing folders are created in the folder that was
/// checked. The leaf is not judged here; the caller checks it after creating
/// it. `std::path::absolute` folds a `..` away first; one that still follows a
/// missing folder is refused, as its target is not known yet.
pub(super) fn check_existing_part(path: &Path) -> Result<PathBuf, String> {
    let absolute = std::path::absolute(path).map_err(|e| format!("cannot create it: {e}"))?;
    let existing = absolute
        .ancestors()
        .find(|a| a.exists())
        .ok_or_else(|| "cannot create it: no existing parent folder".to_owned())?;
    let tail = absolute.strip_prefix(existing).unwrap_or(Path::new(""));
    if tail
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("cannot create it: a \"..\" follows a folder that does not exist".to_owned());
    }
    let resolved = check_ancestors(existing, "the data directory")?;
    windows_dacl::check_trusted_ancestor(&resolved).map_err(|r| {
        r.replace(
            "{what}",
            &format!(
                "the parent directory {} of the data directory",
                resolved.display()
            ),
        )
    })?;
    Ok(resolved.join(tail))
}
