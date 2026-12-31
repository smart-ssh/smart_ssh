//! Issue #128 / Spec 0054, part 3: uploading a whole local folder.
//!
//! The walk and its grant checks live in `app_logic::folder_upload`; this
//! file drives the transfer: it creates the remote folders, uploads each
//! file through [`upload_file`] (one `sftp-transfer-*` event pair per file,
//! like the recursive download) and builds the summary.
//!
//! Nothing existing is overwritten without confirmation: the user confirms
//! a list of remote files (see [`sftp_upload_folder_preview`]); the upload
//! re-checks every target and writes over an existing file only if its path
//! is in that confirmed list. Existing remote folders are reused (merge).

use std::collections::HashMap;

use tauri::{AppHandle, State};

use app_logic::error::{CommandError, CommandResult};
use app_logic::events::EventEmitter;
use app_logic::folder_upload::{
    join_remote, plan_folder, FailedEntry, FolderUploadPlan, FolderUploadPreview,
    FolderUploadSummary, OverwriteTarget, SkipReason, SkippedEntry,
};
use app_logic::local_path_grants::{GrantSnapshot, GrantedLocalPath, LocalPathGrants};
use app_logic::session::{Session, SessionManager};
use app_logic::sftp_ops::replace::{
    check_replaceable, preview_overwrite, ConfirmedOverwrite, REPLACE_LINK_UNRESOLVED,
    REPLACE_NOT_A_FILE,
};
use app_logic::sftp_ops::UploadTree;
use app_logic::state::{AppState, SessionId};
use ssh_manager_core::ssh::SftpSession;
use ssh_manager_core::ssh::SshError;

use super::transfer::{stopped_error, upload_file, FileRun, FILE_OPERATION_STOPPED};
use super::{authorize_local_path, grant_for_live_session};
use crate::commands::elevation::{
    audit_elevated_change, lock_browser_sftp, run_browser_command, BrowserChannel, ElevatedAudit,
};
use crate::elevated_sftp::ElevatedSftpRegistry;
use crate::event_emitter::TauriEventEmitter;
use crate::file_ops::OpKind;

/// The upload button's "Upload folder" entry: native folder dialog in the
/// backend (same pattern as `pick_upload_files`); the picked folder is
/// granted to this session. `None` = cancelled.
#[tauri::command]
pub async fn pick_upload_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    grants: State<'_, LocalPathGrants>,
    session_id: SessionId,
    title: String,
) -> CommandResult<Option<String>> {
    app_logic::session::require_session(&state.sessions, session_id)?;
    let Some(path) = super::pick_folder_dialog(&app, &title).await? else {
        return Ok(None);
    };
    Ok(
        grant_for_live_session(&state.sessions, grants.inner(), session_id, vec![path])
            .into_iter()
            .next(),
    )
}

/// Tells the frontend which of the granted `local_paths` are folders, so a
/// drop of mixed files and folders can be routed. A path that is not
/// granted or cannot be read counts as "not a folder" and fails later at
/// the actual upload with the normal refusal.
#[tauri::command]
pub async fn sftp_local_paths_are_folders(
    state: State<'_, AppState>,
    grants: State<'_, LocalPathGrants>,
    session_id: SessionId,
    local_paths: Vec<String>,
) -> CommandResult<Vec<bool>> {
    let edit_root = crate::edit_copies::instance_root();
    Ok(local_paths_are_folders(
        &state.sessions,
        grants.inner(),
        edit_root.as_deref(),
        session_id,
        &local_paths,
    ))
}

pub(super) fn local_paths_are_folders(
    sessions: &SessionManager,
    grants: &LocalPathGrants,
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
    local_paths: &[String],
) -> Vec<bool> {
    local_paths
        .iter()
        .map(|p| {
            authorize_local_path(sessions, grants, edit_root, session_id, p)
                .map(|g| g.as_path().is_dir())
                .unwrap_or(false)
        })
        .collect()
}

fn snapshot_for(
    sessions: &SessionManager,
    grants: &LocalPathGrants,
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
) -> CommandResult<GrantSnapshot> {
    if sessions.get(session_id).is_none() {
        return Err(app_logic::local_path_grants::local_path_not_granted());
    }
    let edit_dir = super::edit_session_dir_in(edit_root, session_id).ok();
    Ok(grants.snapshot(session_id, edit_dir.as_deref()))
}

async fn plan_blocking(
    root: &GrantedLocalPath,
    snapshot: &GrantSnapshot,
) -> CommandResult<FolderUploadPlan> {
    let (root, snapshot) = (root.clone(), snapshot.clone());
    tokio::task::spawn_blocking(move || plan_folder(&root, &snapshot))
        .await
        .map_err(|e| {
            app_logic::error::CommandError::with_code(
                format!("Hintergrund-Task für Ordner-Upload fehlgeschlagen: {e}"),
                "BACKGROUND_TASK_FAILED",
            )
        })?
}

/// `Some(is_dir)` if the remote path exists, `None` if there is nothing
/// ("no such file"); every other error is passed on (issue #2270). Does not
/// follow a link: a link is an existing file, whatever it points to — the
/// same check as `sftp_exists`.
async fn remote_kind(sftp: &mut impl SftpSession, path: &str) -> Result<Option<bool>, SshError> {
    match sftp.lstat(path).await {
        Ok(entry) => Ok(Some(entry.is_dir)),
        Err(SshError::SftpNoSuchFile(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

/// A target an upload never replaces, whatever the user confirms.
fn is_refused_target(err: &CommandError) -> bool {
    matches!(err.code, Some(REPLACE_LINK_UNRESOLVED | REPLACE_NOT_A_FILE))
}

/// First step of a folder upload: what would be uploaded, and which
/// existing remote files it would overwrite. Uploads nothing; on the normal
/// channel it briefly creates and removes an empty probe file next to each
/// existing target (issue #2275).
#[tauri::command]
pub async fn sftp_upload_folder_preview(
    state: State<'_, AppState>,
    elevated: State<'_, ElevatedSftpRegistry>,
    grants: State<'_, LocalPathGrants>,
    session_id: SessionId,
    local_path: String,
    remote_dir: String,
    elevated_user: Option<String>,
) -> CommandResult<FolderUploadPreview> {
    let edit_root = crate::edit_copies::instance_root();
    let root = authorize_local_path(
        &state.sessions,
        grants.inner(),
        edit_root.as_deref(),
        session_id,
        &local_path,
    )?;
    let snapshot = snapshot_for(
        &state.sessions,
        grants.inner(),
        edit_root.as_deref(),
        session_id,
    )?;
    run_browser_command(
        &state,
        elevated.inner(),
        session_id,
        elevated_user,
        |session, channel| async move {
            preview_impl(&session, &channel, &snapshot, &root, &remote_dir).await
        },
    )
    .await
}

pub(super) async fn preview_impl(
    session: &Session,
    channel: &BrowserChannel,
    snapshot: &GrantSnapshot,
    root: &GrantedLocalPath,
    remote_dir: &str,
) -> CommandResult<FolderUploadPreview> {
    let plan = plan_blocking(root, snapshot).await?;
    let remote_root = join_remote(remote_dir, &plan.folder_name);
    let mut overwrites = Vec::new();
    {
        let mut guard = lock_browser_sftp(session, channel).await;
        let mut sftp = guard.sftp().await?;
        // Refused here already (issue #2270), before the user is asked about
        // overwriting anything.
        UploadTree::open(
            &mut sftp,
            remote_dir,
            &plan.folder_name,
            &plan.dirs,
            channel.elevated_target_user(),
        )
        .await?;
        for file in &plan.files {
            let remote = join_remote(&remote_root, &file.relative);
            // An existing *folder* at a file's path is not an overwrite;
            // the upload reports it as a failure for that file.
            if remote_kind(&mut sftp, &remote).await? == Some(false) {
                match preview_overwrite(&mut sftp, &remote).await {
                    Ok(Some(shown)) => overwrites.push(OverwriteTarget {
                        path: remote,
                        shown,
                    }),
                    Ok(None) => {}
                    // Never replaced (issue #2275): the upload lists it as
                    // failed with the reason.
                    Err(err) if is_refused_target(&err) => {}
                    Err(err) => return Err(err),
                }
            }
        }
    }
    Ok(FolderUploadPreview {
        folder_name: plan.folder_name,
        file_count: plan.files.len() as u32,
        folder_count: plan.dirs.len() as u32,
        overwrites,
        skipped: plan.skipped,
    })
}

/// Second step: the upload. `confirmed_overwrites` are the remote files the
/// user saw in the preview and agreed to overwrite; any other existing file
/// is left untouched and listed as skipped.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
#[tauri::command]
pub async fn sftp_upload_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    elevated: State<'_, ElevatedSftpRegistry>,
    grants: State<'_, LocalPathGrants>,
    session_id: SessionId,
    local_path: String,
    remote_dir: String,
    confirmed_overwrites: Vec<OverwriteTarget>,
    elevated_user: Option<String>,
) -> CommandResult<FolderUploadSummary> {
    let edit_root = crate::edit_copies::instance_root();
    let root = authorize_local_path(
        &state.sessions,
        grants.inner(),
        edit_root.as_deref(),
        session_id,
        &local_path,
    )?;
    let snapshot = snapshot_for(
        &state.sessions,
        grants.inner(),
        edit_root.as_deref(),
        session_id,
    )?;
    let confirmed: HashMap<String, ConfirmedOverwrite> = confirmed_overwrites
        .into_iter()
        .map(|target| (target.path, target.shown))
        .collect();
    run_browser_command(
        &state,
        elevated.inner(),
        session_id,
        elevated_user,
        |session, channel| async move {
            upload_folder_impl(
                &TauriEventEmitter(app.clone()),
                &session,
                &channel,
                session_id,
                &snapshot,
                &root,
                &remote_dir,
                &confirmed,
            )
            .await
        },
    )
    .await
}

/// The folder a file at `relative` lies in, relative to the target folder.
fn parent_of(relative: &str) -> &str {
    relative.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// Makes sure a remote folder exists. `Ok(true)` = created now. `inside` is
/// the tree and the folder (relative to it) the new folder is created in; it
/// is checked again right before the `MKDIR`.
async fn ensure_remote_dir(
    sftp: &mut impl SftpSession,
    elevated_user: Option<&ElevatedAudit>,
    path: &str,
    inside: Option<(&UploadTree, &str)>,
) -> CommandResult<bool> {
    // Not following a link: a link at a folder's path is a conflict, whatever
    // it points to (issue #2270). Writing below it is what
    // [`UploadTree::check`] guards, with the limits described there.
    match remote_kind(sftp, path).await? {
        Some(true) => Ok(false),
        Some(false) => Err(CommandError::with_code(
            "Am Zielpfad existiert bereits eine Datei, kein Ordner.",
            "SFTP_TARGET_IS_A_FILE",
        )),
        None => {
            if let Some((tree, parent)) = inside {
                tree.check(sftp, parent).await?;
            }
            let result = sftp.create_dir(path).await;
            audit_elevated_change(elevated_user, "mkdir", path, result.is_ok());
            result?;
            Ok(true)
        }
    }
}

/// What is at the remote path of a file of the upload (see [`remote_kind`]),
/// after the folder it lies in is checked again (issue #2270).
async fn existing_kind(
    session: &Session,
    channel: &BrowserChannel,
    tree: &UploadTree,
    relative: &str,
    remote: &str,
) -> CommandResult<Option<bool>> {
    let mut guard = lock_browser_sftp(session, channel).await;
    let mut sftp = guard.sftp().await?;
    tree.check(&mut sftp, parent_of(relative)).await?;
    Ok(remote_kind(&mut sftp, remote).await?)
}

/// Lists an existing file the user did not confirm in `summary`: as failed if
/// no confirmation could overwrite it (issue #2275), else as skipped. Looks
/// only, creates nothing.
async fn leave_alone(
    session: &Session,
    channel: &BrowserChannel,
    remote: &str,
    relative: &str,
    summary: &mut FolderUploadSummary,
) {
    let refusal = async {
        let mut guard = lock_browser_sftp(session, channel).await;
        let mut sftp = guard.sftp().await.ok()?;
        check_replaceable(&mut sftp, remote)
            .await
            .err()
            .filter(is_refused_target)
    };
    match refusal.await {
        Some(err) => summary.failed.push(FailedEntry {
            path: relative.to_string(),
            error: channel.transfer_error_message(&err),
            error_code: err.code.map(str::to_owned),
        }),
        None => summary.skipped.push(SkippedEntry {
            path: relative.to_string(),
            reason: SkipReason::OverwriteNotConfirmed,
        }),
    }
}

/// Makes the target folder `<remote_dir>/<name>` of `plan` and returns the
/// tree the rest of the upload is checked against (issue #2270): read, made and
/// checked in one lock hold. `true` = the folder was created now.
async fn open_target(
    session: &Session,
    channel: &BrowserChannel,
    remote_dir: &str,
    plan: &FolderUploadPlan,
) -> CommandResult<(UploadTree, bool)> {
    let mut guard = lock_browser_sftp(session, channel).await;
    let elevated_user = guard.elevated_user();
    let mut sftp = guard.sftp().await?;
    let tree = UploadTree::open(
        &mut sftp,
        remote_dir,
        &plan.folder_name,
        &plan.dirs,
        channel.elevated_target_user(),
    )
    .await?;
    let path = join_remote(remote_dir, &plan.folder_name);
    let created = ensure_remote_dir(&mut sftp, elevated_user.as_ref(), &path, None).await?;
    tree.check(&mut sftp, "").await?;
    Ok((tree, created))
}

#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(super) async fn upload_folder_impl(
    emitter: &dyn EventEmitter,
    session: &Session,
    channel: &BrowserChannel,
    session_id: SessionId,
    snapshot: &GrantSnapshot,
    root: &GrantedLocalPath,
    remote_dir: &str,
    confirmed_overwrites: &HashMap<String, ConfirmedOverwrite>,
) -> CommandResult<FolderUploadSummary> {
    let plan = plan_blocking(root, snapshot).await?;
    let remote_root = join_remote(remote_dir, &plan.folder_name);
    // Issue #622: ein Vorgang für den ganzen Ordner (Bestätigungsdialog,
    // Abbrechen); Dateizahl und Gesamtgröße sind nach dem Durchlaufen des
    // Baums bekannt.
    let op_guard = channel.register_op(uuid::Uuid::new_v4(), OpKind::Upload, &remote_root);
    let op = op_guard.handle();
    {
        let locals: Vec<_> = plan
            .files
            .iter()
            .map(|f| f.local.as_path().to_path_buf())
            .collect();
        let count = locals.len() as u64;
        let total = tokio::task::spawn_blocking(move || {
            locals
                .iter()
                .filter_map(|p| std::fs::metadata(p).ok())
                .map(|m| m.len())
                .sum::<u64>()
        })
        .await
        .unwrap_or(0);
        op.set_files(0, Some(count));
        op.set_bytes_total(Some(total));
    }
    let run = FileRun {
        emitter,
        session,
        channel,
        session_id,
        op,
        folder: true,
    };
    let mut base_bytes = 0u64;
    let mut summary = FolderUploadSummary {
        folder_name: plan.folder_name.clone(),
        skipped: plan.skipped.clone(),
        ..Default::default()
    };

    // Without the target folder there is nothing to continue with.
    let (tree, created) = open_target(session, channel, remote_dir, &plan).await?;
    summary.folders_created += u32::from(created);
    let mut failed_dirs: Vec<String> = Vec::new();
    for dir in &plan.dirs {
        if failed_dirs
            .iter()
            .any(|f| dir.starts_with(&format!("{f}/")))
        {
            continue;
        }
        let inside = Some((&tree, parent_of(dir)));
        let made = async {
            let mut guard = lock_browser_sftp(session, channel).await;
            let elevated_user = guard.elevated_user();
            let mut sftp = guard.sftp().await?;
            let path = join_remote(&remote_root, dir);
            ensure_remote_dir(&mut sftp, elevated_user.as_ref(), &path, inside).await
        };
        match made.await {
            Ok(created) => summary.folders_created += u32::from(created),
            Err(err) => {
                summary.failed.push(FailedEntry {
                    path: dir.clone(),
                    error: channel.transfer_error_message(&err),
                    error_code: err.code.map(str::to_owned),
                });
                failed_dirs.push(dir.clone());
            }
        }
    }

    for file in &plan.files {
        if op.is_user_stopped() {
            return Err(stopped_error());
        }
        if failed_dirs
            .iter()
            .any(|f| file.relative.starts_with(&format!("{f}/")))
        {
            summary.not_attempted += 1;
            continue;
        }
        let remote = join_remote(&remote_root, &file.relative);
        let existing = existing_kind(session, channel, &tree, &file.relative, &remote).await;
        match existing {
            Err(err) => {
                summary.failed.push(FailedEntry {
                    path: file.relative.clone(),
                    error: channel.transfer_error_message(&err),
                    error_code: err.code.map(str::to_owned),
                });
                continue;
            }
            Ok(Some(true)) => {
                summary.failed.push(FailedEntry {
                    path: file.relative.clone(),
                    error: "Am Zielpfad existiert bereits ein Ordner.".to_string(),
                    error_code: None,
                });
                continue;
            }
            Ok(Some(false)) if !confirmed_overwrites.contains_key(&remote) => {
                leave_alone(session, channel, &remote, &file.relative, &mut summary).await;
                continue;
            }
            Ok(_) => {}
        }
        // The grant is checked again right before the read: the file may
        // have been replaced (e.g. by a link) since the walk.
        let (snap, path) = (snapshot.clone(), file.local.as_path().to_path_buf());
        let fresh = tokio::task::spawn_blocking(move || snap.check(&path))
            .await
            .map_err(|e| {
                app_logic::error::CommandError::with_code(
                    format!("Hintergrund-Task für Ordner-Upload fehlgeschlagen: {e}"),
                    "BACKGROUND_TASK_FAILED",
                )
            })?;
        let result = match fresh {
            Ok(local) => {
                upload_file(
                    &run,
                    uuid::Uuid::new_v4(),
                    local.as_path(),
                    &remote,
                    base_bytes,
                    // Only a file the user saw in the preview may be replaced;
                    // anything else is created exclusively (issue #2270).
                    confirmed_overwrites.get(&remote),
                )
                .await
            }
            Err(err) => Err(err),
        };
        match result {
            Ok(sent) => {
                summary.files_uploaded += 1;
                base_bytes += sent;
                op.add_files_done();
            }
            // Gestoppt: der ganze Ordner-Upload endet, die Zeile trägt den
            // Zustand.
            Err(err) if err.code == Some(FILE_OPERATION_STOPPED) => return Err(err),
            Err(err) => summary.failed.push(FailedEntry {
                path: file.relative.clone(),
                error: channel.transfer_error_message(&err),
                error_code: err.code.map(str::to_owned),
            }),
        }
    }
    Ok(summary)
}
