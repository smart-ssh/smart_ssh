//! Issue #128 / Spec 0054, part 3: planning of a recursive folder upload.
//!
//! [`plan_folder`] walks a granted local folder and returns what would be
//! uploaded. It reads only directory listings and file metadata, never file
//! contents. Rules (ADR 0144):
//!
//! - Symbolic links are never followed: they are listed as skipped.
//! - Every file and subfolder must pass the grant rule (canonicalised, inside
//!   a grant of the session) — the same rule as a single upload. An entry
//!   that fails it is skipped and listed.
//! - Special files (sockets, pipes, devices) and names that are not valid
//!   UTF-8 are skipped and listed.
//! - Depth and entry count are bounded, so a very deep or huge tree cannot
//!   hold the walk indefinitely.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::sftp_ops::replace::ConfirmedOverwrite;

use crate::error::CommandError;
use crate::local_path_grants::{GrantSnapshot, GrantedLocalPath};

/// Deepest folder level that is walked (the root is level 0).
pub const MAX_DEPTH: usize = 64;
/// Most entries (files + folders) one folder upload may contain.
pub const MAX_ENTRIES: usize = 100_000;

/// Why an entry is not part of the folder upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SkipReason {
    Symlink,
    TooDeep,
    Unsupported,
    NotGranted,
    /// The remote file exists and the user did not confirm overwriting it.
    OverwriteNotConfirmed,
}

/// An entry left out of the upload, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedEntry {
    /// Path relative to the uploaded folder, `/`-separated.
    pub path: String,
    pub reason: SkipReason,
}

/// An entry whose upload was attempted and failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedEntry {
    pub path: String,
    pub error: String,
    /// Stable code of `error`, if it has one (issue #2270).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// A temporary file the failed replacement left on the server (issue
    /// #2275).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leftover_path: Option<String>,
}

/// One file the folder upload will transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    /// Relative to the uploaded folder, `/`-separated.
    pub relative: String,
    pub local: GrantedLocalPath,
}

/// What [`plan_folder`] found below a granted folder: the structure to
/// create remotely, the files to send and the entries left out.
#[derive(Debug, Clone)]
pub struct FolderUploadPlan {
    /// Name of the folder, the first segment below the remote target.
    pub folder_name: String,
    /// Subfolders, relative, parents before children.
    pub dirs: Vec<String>,
    pub files: Vec<PlannedFile>,
    /// Entries left out of the plan, each with its reason.
    pub skipped: Vec<SkippedEntry>,
}

/// Result of an executed folder upload, shown to the user as the summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderUploadSummary {
    pub folder_name: String,
    pub files_uploaded: u32,
    pub folders_created: u32,
    pub skipped: Vec<SkippedEntry>,
    pub failed: Vec<FailedEntry>,
    /// Files below a folder that could not be created; not attempted.
    pub not_attempted: u32,
}

/// One existing remote file of a folder upload, as shown in the confirmation
/// and sent back with it (issue #2275).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverwriteTarget {
    pub path: String,
    #[serde(flatten)]
    pub shown: ConfirmedOverwrite,
}

/// What the user is asked before a folder upload starts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderUploadPreview {
    pub folder_name: String,
    pub file_count: u32,
    pub folder_count: u32,
    /// Existing remote files that the upload would overwrite.
    pub overwrites: Vec<OverwriteTarget>,
    pub skipped: Vec<SkippedEntry>,
}

/// `parent` + `/` + `name`; just `name` for an empty `parent`.
pub fn join_relative(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

/// `base` + `/` + `rel`, without doubling the slash for `/`.
pub fn join_remote(base: &str, rel: &str) -> String {
    if base.ends_with('/') {
        format!("{base}{rel}")
    } else {
        format!("{base}/{rel}")
    }
}

const FOLDER_UPLOAD_NAME_INVALID: &str = "FOLDER_UPLOAD_NAME_INVALID";
const FOLDER_UPLOAD_NOT_A_FOLDER: &str = "FOLDER_UPLOAD_NOT_A_FOLDER";
const FOLDER_UPLOAD_TOO_MANY_ENTRIES: &str = "FOLDER_UPLOAD_TOO_MANY_ENTRIES";
const FOLDER_UPLOAD_IO_FAILED: &str = "FOLDER_UPLOAD_IO_FAILED";

fn io_failed(err: std::io::Error) -> CommandError {
    CommandError::with_code(err.to_string(), FOLDER_UPLOAD_IO_FAILED)
}

pub fn plan_folder(
    root: &GrantedLocalPath,
    grants: &GrantSnapshot,
) -> Result<FolderUploadPlan, CommandError> {
    let root_path = root.as_path();
    let folder_name = root_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| {
            CommandError::with_code(
                "Der lokale Ordner hat keinen verwendbaren Namen.",
                FOLDER_UPLOAD_NAME_INVALID,
            )
        })?
        .to_string();
    let meta = std::fs::symlink_metadata(root_path).map_err(io_failed)?;
    if !meta.is_dir() {
        return Err(CommandError::with_code(
            "Der gewählte lokale Pfad ist kein Ordner.",
            FOLDER_UPLOAD_NOT_A_FOLDER,
        ));
    }

    let mut plan = FolderUploadPlan {
        folder_name,
        dirs: Vec::new(),
        files: Vec::new(),
        skipped: Vec::new(),
    };
    let mut entries_seen = 0usize;
    // Depth-first, pre-order: a folder is listed before its content.
    let mut stack: Vec<(PathBuf, String, usize)> =
        vec![(root_path.to_path_buf(), String::new(), 0)];
    while let Some((dir, rel_dir, depth)) = stack.pop() {
        let mut children: Vec<(String, PathBuf, std::fs::FileType)> = Vec::new();
        for entry in std::fs::read_dir(&dir).map_err(io_failed)? {
            let entry = entry.map_err(io_failed)?;
            let rel_name = entry.file_name();
            let file_type = entry.file_type().map_err(io_failed)?;
            match rel_name.to_str() {
                Some(name) => children.push((name.to_string(), entry.path(), file_type)),
                None => plan.skipped.push(SkippedEntry {
                    path: join_relative(&rel_dir, &rel_name.to_string_lossy()),
                    reason: SkipReason::Unsupported,
                }),
            }
        }
        children.sort_by(|a, b| a.0.cmp(&b.0));
        // Pushed in reverse so the sorted order is the pop order.
        let mut subdirs = Vec::new();
        for (name, path, file_type) in children {
            let rel = join_relative(&rel_dir, &name);
            entries_seen += 1;
            if entries_seen > MAX_ENTRIES {
                return Err(CommandError::with_code(
                    format!(
                        "Der Ordner enthält mehr als {MAX_ENTRIES} Einträge und wird nicht hochgeladen."
                    ),
                    FOLDER_UPLOAD_TOO_MANY_ENTRIES,
                ));
            }
            if file_type.is_symlink() {
                plan.skipped.push(SkippedEntry {
                    path: rel,
                    reason: SkipReason::Symlink,
                });
            } else if file_type.is_dir() {
                if depth + 1 > MAX_DEPTH {
                    plan.skipped.push(SkippedEntry {
                        path: rel,
                        reason: SkipReason::TooDeep,
                    });
                } else if grants.check(&path).is_err() {
                    plan.skipped.push(SkippedEntry {
                        path: rel,
                        reason: SkipReason::NotGranted,
                    });
                } else {
                    plan.dirs.push(rel.clone());
                    subdirs.push((path, rel, depth + 1));
                }
            } else if file_type.is_file() {
                match grants.check(&path) {
                    Ok(local) => plan.files.push(PlannedFile {
                        relative: rel,
                        local,
                    }),
                    Err(_) => plan.skipped.push(SkippedEntry {
                        path: rel,
                        reason: SkipReason::NotGranted,
                    }),
                }
            } else {
                plan.skipped.push(SkippedEntry {
                    path: rel,
                    reason: SkipReason::Unsupported,
                });
            }
        }
        stack.extend(subdirs.into_iter().rev());
    }
    // `dirs` was filled when a folder was found, i.e. before its content is
    // listed, and a folder is found only while its parent is listed: parents
    // always precede children.
    Ok(plan)
}

#[cfg(test)]
mod tests;
