//! Issue #2270: what the folders of a folder upload must be before anything is
//! created in them.

use ssh_manager_core::ssh::{SftpSession, SshError};

use super::{absolute_path, normalized, only_root_or_owner_can_change, InsideRoot};
use crate::error::{CommandError, CommandResult};

/// Error code: an elevated folder upload would write where another user can
/// write, or below such a folder or a link.
pub const UPLOAD_FOLDER_NOT_PRIVATE: &str = "SFTP_UPLOAD_FOLDER_NOT_PRIVATE";

/// The folder tree of one folder upload: the target folder
/// `<destination>/<name>` and the folders below it.
pub struct UploadTree {
    destination: String,
    root: String,
    guard: Guard,
}

enum Guard {
    /// Normal channel: the upload writes with the user's own rights. A folder
    /// must still be reached without a link. Holds the canonical path the
    /// target folder has to have, if the server resolves links.
    NoLink { canonical_root: Option<String> },
    /// Elevated: no user but root and `uid` may be able to change any folder
    /// on the way, so nobody else can swap one between a check and the request
    /// that follows it. `destination_depth` is the number of names of the
    /// absolute destination.
    Private { uid: u32, destination_depth: usize },
}

impl UploadTree {
    /// Reads what the tree is checked against and, on the elevated channel,
    /// refuses the upload ([`UPLOAD_FOLDER_NOT_PRIVATE`]) if another user can
    /// write to the destination or a folder above it, to the target folder or
    /// to one of the planned `folders` (relative to it) that already exists.
    /// Changes nothing.
    ///
    /// `elevated_user` is the target user of the elevated channel. On the
    /// normal channel the canonical path is the destination's plus `name`: it
    /// is taken from the folder above, so a target folder that is replaced at
    /// any time, also before it is first looked at, does not match.
    pub async fn open(
        sftp: &mut dyn SftpSession,
        destination: &str,
        name: &str,
        folders: &[String],
        elevated_user: Option<&str>,
    ) -> CommandResult<Self> {
        let root = InsideRoot::join(destination, name);
        if !sftp.runs_elevated() {
            let canonical_root = sftp
                .real_path(destination)
                .await
                .ok()
                .map(|canonical| InsideRoot::join(&canonical, name));
            return Ok(Self {
                destination: destination.to_string(),
                root,
                guard: Guard::NoLink { canonical_root },
            });
        }
        let uid = target_uid(sftp, elevated_user).await?;
        let absolute = absolute_path(sftp, destination).await?;
        let tree = Self {
            destination: destination.to_string(),
            root,
            guard: Guard::Private {
                uid,
                destination_depth: absolute.split('/').filter(|n| !n.is_empty()).count(),
            },
        };
        tree.check_private(sftp, &absolute).await?;
        // A parent comes before its folders, so each one is looked up below a
        // folder that passed.
        let root_rel = std::iter::once("");
        for rel in root_rel.chain(folders.iter().map(String::as_str)) {
            let path = absolute_path(sftp, &InsideRoot::join(&tree.root, rel)).await?;
            match sftp.lstat(&path).await {
                Ok(entry) if entry.is_dir && !entry.is_symlink => {
                    if !only_root_or_owner_can_change(&entry, uid, false) {
                        return Err(not_private(&path));
                    }
                }
                // Missing: created by the upload and checked before it is
                // written to. A file or link there is the entry's own
                // conflict.
                Ok(_) | Err(SshError::SftpNoSuchFile(_)) => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(tree)
    }

    /// `Ok` while something may be created in the folder `rel` (below the
    /// target folder, empty for the target folder itself).
    ///
    /// Normal channel: the folder is still reached without a link (its
    /// canonical path is the expected one, or, where the server does not
    /// resolve links, every folder from the target folder down to it is an
    /// `lstat`ed folder and no link). The request that creates something there
    /// is a separate one, so a folder that is replaced in between is not
    /// covered. Elevated: every folder from `/` down to it passes the
    /// ownership rule of [`UploadTree::open`].
    pub async fn check(&self, sftp: &mut dyn SftpSession, rel: &str) -> CommandResult<()> {
        let path = InsideRoot::join(&self.root, rel);
        match &self.guard {
            Guard::Private { .. } => {
                let absolute = absolute_path(sftp, &path).await?;
                self.check_private(sftp, &absolute).await
            }
            Guard::NoLink { canonical_root } => {
                if let Some(canonical_root) = canonical_root {
                    if let Ok(canonical) = sftp.real_path(&path).await {
                        let expected = InsideRoot::join(canonical_root, rel);
                        return if normalized(&canonical) == normalized(&expected) {
                            Ok(())
                        } else {
                            Err(SshError::SftpTreeChanged(path).into())
                        };
                    }
                }
                let mut current = self.root.clone();
                let mut names = rel.split('/').filter(|n| !n.is_empty());
                loop {
                    let entry = sftp.lstat(&current).await?;
                    if entry.is_symlink || !entry.is_dir {
                        return Err(SshError::SftpTreeChanged(path).into());
                    }
                    let Some(name) = names.next() else {
                        return Ok(());
                    };
                    current = InsideRoot::join(&current, name);
                }
            }
        }
    }

    /// Elevated: every folder from `/` down to the absolute `folder` is a
    /// folder, no link, and only root or the target user can change it. Above
    /// the destination a sticky folder is enough (others cannot rename what
    /// lies below); from the destination down, others must not be able to
    /// write at all.
    async fn check_private(&self, sftp: &mut dyn SftpSession, folder: &str) -> CommandResult<()> {
        let Guard::Private {
            uid,
            destination_depth,
        } = self.guard
        else {
            return Ok(());
        };
        InsideRoot::walk_chain(sftp, folder, folder, |depth, entry| {
            only_root_or_owner_can_change(entry, uid, depth < destination_depth)
        })
        .await
        .map_err(|err| match err {
            SshError::SftpTreeChanged(_) => not_private(&self.destination),
            other => other.into(),
        })
    }
}

fn not_private(path: &str) -> CommandError {
    CommandError::with_code(
        format!(
            "{path}: with elevated rights, folders are only uploaded where no other user can \
             write and no link leads there"
        ),
        UPLOAD_FOLDER_NOT_PRIVATE,
    )
}

/// The uid of the elevated channel's target user, read from the server's user
/// list. A user that cannot be resolved there refuses the upload.
async fn target_uid(sftp: &mut dyn SftpSession, user: Option<&str>) -> CommandResult<u32> {
    let unknown = || {
        CommandError::with_code(
            "The user id of the elevated target user could not be determined",
            UPLOAD_FOLDER_NOT_PRIVATE,
        )
    };
    let user = user.ok_or_else(unknown)?;
    if user == "root" {
        return Ok(0);
    }
    // By name only, as `sudo -u` reads it (a uid needs `#` there).
    let names = crate::owner_names::load_id_names(sftp).await;
    names
        .users
        .iter()
        .filter(|(_, name)| name.as_str() == user)
        .map(|(uid, _)| *uid)
        .min()
        .ok_or_else(unknown)
}
