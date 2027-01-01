//! Entries the mock reports.

use crate::ssh::RemoteEntry;

/// A mock entry with the given kind, as `lstat` and `list_dir` report it: a
/// directory, a symlink or, with both `false`, a regular file whose type is
/// reported.
pub fn lstat_entry(path: &str, is_dir: bool, is_symlink: bool) -> RemoteEntry {
    RemoteEntry {
        name: path.rsplit('/').next().unwrap_or(path).to_string(),
        path: path.to_string(),
        is_dir,
        size: 0,
        permissions: 0o644,
        modified: chrono::DateTime::from_timestamp(1_700_000_000, 0),
        uid: Some(0),
        gid: Some(0),
        owner: None,
        group: None,
        is_symlink,
        is_regular_file: Some(!is_dir && !is_symlink),
        size_reported: true,
    }
}

/// The entries of the `listed` folders that are direct children of `prefix`
/// (a path ending in `/`).
pub(super) fn listed_below<'a>(
    listed: &'a [String],
    prefix: &'a str,
) -> impl Iterator<Item = RemoteEntry> + 'a {
    listed.iter().filter_map(move |path| {
        let rest = path.strip_prefix(prefix)?;
        (!rest.is_empty() && !rest.contains('/')).then(|| lstat_entry(path, true, false))
    })
}
