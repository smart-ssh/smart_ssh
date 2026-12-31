//! Issue #2110: where a write target resolves to on the server.
//!
//! The reviewed content alone does not say which file gets written: whoever
//! can change a directory entry on the way (a swapped link) can point the same
//! path at another file. So the location is recorded with the proposal and
//! compared again before every step that writes.

use std::collections::VecDeque;

use ssh_manager_core::ssh::{SftpSession, SshError};

use crate::orchestration::proposal_base::ProposalBase;

/// More links than this on one path are treated as a loop.
const MAX_LINKS: usize = 40;

/// Whether `path` starts like a Windows drive path (`C:\`), as the local
/// pseudo-server on Windows takes it; only then is `\` a separator.
fn is_drive_path(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

fn components(path: &str) -> impl DoubleEndedIterator<Item = String> + '_ {
    let windows = is_drive_path(path);
    path.split(move |c| c == '/' || (windows && c == '\\'))
        .filter(|part| !part.is_empty() && *part != ".")
        .map(str::to_string)
}

/// The path `path` names once every symbolic link on the way, including the
/// last component, is followed (`lstat`/`readlink` per component, so it does
/// not depend on a server extension). A part that does not exist is kept as
/// written, together with everything after it. A relative path stays relative
/// to the folder SFTP starts in.
///
/// `None` when it cannot be told: a component cannot be looked at (e.g. in a
/// folder the login user may not search), a link cannot be read, or the links
/// form a loop.
pub(super) async fn resolve_location(sftp: &mut dyn SftpSession, path: &str) -> Option<String> {
    resolve(sftp, path, true).await
}

/// Like [`resolve_location`], but the last component of `path` is kept as
/// written and not looked at: only the folders on the way are followed.
pub(super) async fn resolve_folders(sftp: &mut dyn SftpSession, path: &str) -> Option<String> {
    resolve(sftp, path, false).await
}

async fn resolve(sftp: &mut dyn SftpSession, path: &str, follow_last: bool) -> Option<String> {
    let mut root = if path.starts_with('/') { "/" } else { "" };
    let mut pending: VecDeque<String> = components(path).collect();
    let mut done: Vec<String> = Vec::new();
    let mut links = 0;
    while let Some(part) = pending.pop_front() {
        if part == ".." {
            // `done` holds no links, so the parent is the one in the text.
            match done.last() {
                Some(last) if last != ".." => {
                    done.pop();
                }
                _ if root.is_empty() => done.push(part),
                _ => {}
            }
            continue;
        }
        done.push(part);
        // Links push their targets in front, so the queue runs empty only at
        // the last component of `path` (or of the link target that ends it).
        if !follow_last && pending.is_empty() {
            break;
        }
        let candidate = format!("{root}{}", done.join("/"));
        match sftp.lstat(&candidate).await {
            Ok(entry) if entry.is_symlink => {
                links += 1;
                if links > MAX_LINKS {
                    return None;
                }
                let target = sftp.read_link(&candidate).await.ok()?;
                done.pop();
                if target.starts_with('/') {
                    root = "/";
                    done.clear();
                } else if is_drive_path(&target) {
                    root = "";
                    done.clear();
                }
                for part in components(&target).rev() {
                    pending.push_front(part);
                }
            }
            Ok(_) => {}
            Err(SshError::SftpNoSuchFile(_)) => {
                done.extend(pending.drain(..));
            }
            Err(_) => return None,
        }
    }
    Some(format!("{root}{}", done.join("/")))
}

/// Whether `path` no longer resolves to the location recorded in `reviewed`.
/// `false` when none was recorded; a location that cannot be resolved now
/// counts as moved.
pub(super) async fn moved(sftp: &mut dyn SftpSession, path: &str, reviewed: &ProposalBase) -> bool {
    match reviewed.location() {
        Some(before) => resolve_location(sftp, path).await.as_deref() != Some(before),
        None => false,
    }
}

#[cfg(test)]
mod tests;
