//! Issue #2270: an upload without a confirmed overwrite only creates a new
//! file, all parts go through one open handle, and the existence check tells
//! "free" from "could not find out".

use std::collections::HashMap;

use app_logic::sftp_ops::replace::ConfirmedOverwrite;
use ssh_manager_core::ssh::mock::{lstat_entry, MockSftpSession};
use ssh_manager_core::ssh::{RemoteEntry, SshError};
#[cfg(unix)]
use ssh_transport::LocalFileSession;

use super::local_path_tests::{setup, Setup};
use super::*;
use crate::commands::elevation::BrowserChannel;
use crate::elevated_sftp::ElevatedSftp;
use crate::file_ops::TRANSFER_CHUNK_BYTES;
use crate::test_support::log_capture::capture_logs;

/// The mock keeps its state behind a shared handle, so a builder call on a
/// clone changes this one too.
fn put(remote: &MockSftpSession, path: &str, content: Vec<u8>) {
    let _ = remote.clone().with_file(path, content);
}

fn local_file(dir: &std::path::Path, name: &str, content: &[u8]) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

/// A grant for the file is needed by `Setup::upload`; the edit-session
/// directory of the test session is the one place that always grants.
fn granted_file(s: &Setup, name: &str, content: &[u8]) -> std::path::PathBuf {
    let dir = edit_session_dir_in(s.edit_root(), s.session_id).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    local_file(&dir, name, content)
}

async fn upload_with(
    s: &Setup,
    local: &std::path::Path,
    remote: &str,
    overwrite: bool,
) -> CommandResult<()> {
    let channel = BrowserChannel::for_tests(&s.registry, s.session_id, None);
    let granted = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        local.to_str().unwrap(),
    )?;
    upload_impl(
        &s.emitter,
        &s.session,
        &channel,
        s.session_id,
        &granted,
        remote,
        overwrite.then(Default::default).as_ref(),
    )
    .await
}

/// AC 1: the name is taken after the frontend's check; the upload ends with
/// `SSH_SFTP_ALREADY_EXISTS` and changes nothing (no write, no removal).
#[tokio::test]
async fn test_2270_a_taken_name_ends_with_already_exists_and_changes_nothing() {
    let s = setup().await;
    put(&s.remote, "/t/a.txt", b"alt".to_vec());
    let local = granted_file(&s, "a.txt", b"neu");

    let err = upload_with(&s, &local, "/t/a.txt", false)
        .await
        .expect_err("name is taken");

    assert_eq!(err.code, Some("SSH_SFTP_ALREADY_EXISTS"));
    assert_eq!(s.remote.file_content("/t/a.txt").unwrap(), b"alt");
    // The refusal leads to the overwrite preview, not to a failed row.
    assert_eq!(s.transfer_events(), 0);
    let calls = s.remote.calls();
    assert!(
        calls
            .iter()
            .all(|c| !c.starts_with("exclusive_write") && !c.starts_with("remove")),
        "{calls:?}"
    );
}

/// AC 2: a file of several parts is opened once, every part goes through that
/// handle (never a second open by name), and the handle is closed once.
#[tokio::test]
async fn test_2270_every_part_goes_through_one_open_handle() {
    let s = setup().await;
    let content: Vec<u8> = (0..TRANSFER_CHUNK_BYTES * 2 + 5)
        .map(|i| (i % 251) as u8)
        .collect();
    let local = granted_file(&s, "big.bin", &content);

    upload_with(&s, &local, "/t/big.bin", false).await.unwrap();

    assert_eq!(s.remote.file_content("/t/big.bin").unwrap(), content);
    let calls = s.remote.calls();
    let count = |prefix: &str| calls.iter().filter(|c| c.starts_with(prefix)).count();
    assert_eq!(count("create_file_exclusive /t/big.bin"), 1, "{calls:?}");
    assert_eq!(count("exclusive_write /t/big.bin"), 3, "{calls:?}");
    assert_eq!(count("exclusive_finish /t/big.bin"), 1, "{calls:?}");
    assert_eq!(count("write_range"), 0, "{calls:?}");
}

/// AC 9: a confirmed overwrite replaces the content through one handle; an
/// empty file is created, also over an existing one.
#[tokio::test]
async fn test_2270_confirmed_overwrite_replaces_content_and_empty_file_works() {
    let s = setup().await;
    put(&s.remote, "/t/a.txt", b"altaltaltalt".to_vec());
    let local = granted_file(&s, "a.txt", b"neu");
    upload_with(&s, &local, "/t/a.txt", true).await.unwrap();
    assert_eq!(s.remote.file_content("/t/a.txt").unwrap(), b"neu");
    // Issue #2275: not by emptying the target.
    assert!(s
        .remote
        .calls()
        .iter()
        .all(|c| c != "open_file_writer /t/a.txt"));

    let empty = granted_file(&s, "empty.txt", b"");
    upload_with(&s, &empty, "/t/empty.txt", false)
        .await
        .unwrap();
    assert_eq!(s.remote.file_content("/t/empty.txt").unwrap(), b"");
    upload_with(&s, &empty, "/t/a.txt", true).await.unwrap();
    assert_eq!(s.remote.file_content("/t/a.txt").unwrap(), b"");
}

/// A permission error on the exclusive create is a normal error; there is no
/// second try without exclusivity.
#[tokio::test]
async fn test_2270_a_refused_exclusive_create_is_an_error_without_fallback() {
    let s = setup().await;
    put(&s.remote, "/t/other", b"x".to_vec());
    let remote = s.remote.clone().with_permission_denied("/t/new.txt");
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let local = granted_file(&s, "new.txt", b"neu");

    let err = upload_with(&s, &local, "/t/new.txt", false)
        .await
        .expect_err("refused");

    assert_eq!(err.code, Some("SSH_SFTP_PERMISSION_DENIED"));
    // Any other refusal still shows its row: started and failed.
    assert_eq!(s.transfer_events(), 2);
    assert!(remote.file_content("/t/new.txt").is_none());
    assert!(remote.calls().iter().all(|c| !c.starts_with("write")));
}

/// After an error the app removes the file only if this upload created it.
#[tokio::test]
async fn test_2270_a_failed_upload_removes_only_a_file_it_created() {
    // Created here (no overwrite): removed again.
    let s = setup().await;
    let remote = s.remote.clone().with_write_failure_containing("fail");
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let local = granted_file(&s, "fail.txt", b"neu");
    upload_with(&s, &local, "/t/fail.txt", false)
        .await
        .expect_err("write fails");
    assert!(remote.file_content("/t/fail.txt").is_none(), "removed");
    assert!(remote.calls().iter().any(|c| c == "remove /t/fail.txt"));

    // Confirmed overwrite: the old file stays as it was (issue #2275).
    let s = setup().await;
    let remote = s
        .remote
        .clone()
        .with_write_failure_containing(".smartssh-tmp-");
    put(&remote, "/t/fail.txt", b"alt".to_vec());
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let local = granted_file(&s, "fail.txt", b"neu");
    upload_with(&s, &local, "/t/fail.txt", true)
        .await
        .expect_err("write fails");
    assert_eq!(remote.file_content("/t/fail.txt").unwrap(), b"alt");
    assert!(remote.calls().iter().all(|c| c != "remove /t/fail.txt"));
}

fn finished_ends(s: &Setup) -> Vec<serde_json::Value> {
    s.emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == "sftp-transfer-finished")
        .map(|(_, payload)| payload["end"].clone())
        .collect()
}

/// The partial file is removed only while the name still leads to what the
/// upload created: a folder above replaced by a link (the canonical path
/// differs), a link or a folder at the name itself are left alone, and the
/// failed row names the file.
#[tokio::test]
async fn test_2270_cleanup_does_not_follow_a_replaced_path() {
    // Folder above replaced by a link.
    let s = setup().await;
    let remote = s
        .remote
        .clone()
        .with_write_failure_containing("fail")
        .with_real_path("/t", "/elsewhere/t");
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let local = granted_file(&s, "fail.txt", b"neu");
    upload_with(&s, &local, "/t/fail.txt", false)
        .await
        .expect_err("write fails");
    assert!(remote.file_content("/t/fail.txt").is_some(), "kept");
    assert!(remote.calls().iter().all(|c| !c.starts_with("remove")));
    let ends = finished_ends(&s);
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0]["state"], "failed");
    assert_eq!(ends[0]["incompleteRemotePath"], "/t/fail.txt");

    // No canonical answer: the lstat chain finds the link above.
    let s = setup().await;
    let remote = s
        .remote
        .clone()
        .with_write_failure_containing("fail")
        .with_lstat_rule(|p| (p == "/t").then(|| Ok(lstat_entry(p, false, true))));
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let local = granted_file(&s, "fail.txt", b"neu");
    upload_with(&s, &local, "/t/fail.txt", false)
        .await
        .expect_err("write fails");
    assert!(remote.calls().iter().all(|c| !c.starts_with("remove")));
    assert_eq!(finished_ends(&s)[0]["incompleteRemotePath"], "/t/fail.txt");

    // The name itself became a link: not removed through it.
    let s = setup().await;
    let remote = s
        .remote
        .clone()
        .with_write_failure_containing("fail")
        .with_real_path("/t", "/t")
        .with_lstat_rule(|p| (p == "/t/fail.txt").then(|| Ok(lstat_entry(p, false, true))));
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let local = granted_file(&s, "fail.txt", b"neu");
    upload_with(&s, &local, "/t/fail.txt", false)
        .await
        .expect_err("write fails");
    assert!(remote.calls().iter().all(|c| !c.starts_with("remove")));
    assert_eq!(finished_ends(&s)[0]["incompleteRemotePath"], "/t/fail.txt");

    // Unchanged path (canonical answer equal): removed, nothing named.
    let s = setup().await;
    let remote = s
        .remote
        .clone()
        .with_write_failure_containing("fail")
        .with_real_path("/t", "/t");
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let local = granted_file(&s, "fail.txt", b"neu");
    upload_with(&s, &local, "/t/fail.txt", false)
        .await
        .expect_err("write fails");
    assert!(remote.file_content("/t/fail.txt").is_none(), "removed");
    assert!(finished_ends(&s)[0].get("incompleteRemotePath").is_none());
}

/// A confirmed overwrite written in place (folder not writable) that fails
/// halfway leaves the file as it is; the row names it.
#[tokio::test]
async fn test_2270_a_failed_confirmed_overwrite_names_the_incomplete_file() {
    let s = setup().await;
    let remote = s
        .remote
        .clone()
        .with_write_failure_containing("fail")
        .with_unwritable_dir("/t");
    put(&remote, "/t/fail.txt", b"alt".to_vec());
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let local = granted_file(&s, "fail.txt", b"neu");
    let channel = BrowserChannel::for_tests(&s.registry, s.session_id, None);
    let granted = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        local.to_str().unwrap(),
    )
    .unwrap();
    let in_place = ConfirmedOverwrite {
        link_target: None,
        in_place: true,
        ..Default::default()
    };
    upload_impl(
        &s.emitter,
        &s.session,
        &channel,
        s.session_id,
        &granted,
        "/t/fail.txt",
        Some(&in_place),
    )
    .await
    .expect_err("write fails");
    assert_eq!(finished_ends(&s)[0]["incompleteRemotePath"], "/t/fail.txt");
}

/// A stop (cancel, revocation) ends in `discard_partial_upload`: it removes the
/// partial file only with the owner of the file this upload created.
#[tokio::test]
async fn test_2270_a_stopped_upload_removes_only_a_file_it_created() {
    for (created_uid, removed) in [(Some(0), true), (None, false)] {
        let s = setup().await;
        let remote = s.remote.clone();
        put(&remote, "/t/part.txt", b"teil".to_vec());
        s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
        let channel = BrowserChannel::for_tests(&s.registry, s.session_id, None);
        let op = crate::file_ops::OpHandle::detached();
        let run = FileRun {
            emitter: &s.emitter,
            session: &s.session,
            channel: &channel,
            session_id: s.session_id,
            op: &op,
            folder: false,
        };
        let incomplete = transfer::discard_partial_upload(
            &run,
            &transfer::Partial::Created {
                path: "/t/part.txt".into(),
                uid: created_uid,
            },
        )
        .await;
        assert_eq!(remote.file_content("/t/part.txt").is_none(), removed);
        assert_eq!(
            incomplete.is_some(),
            !removed,
            "created_uid={created_uid:?}"
        );
    }
}

/// AC 3: only "no such file" is free; a permission error and a closed
/// connection are errors, and a link counts as existing.
#[tokio::test]
async fn test_2270_exists_reports_errors_and_treats_only_not_found_as_free() {
    let s = setup().await;
    let channel = BrowserChannel::for_tests(&s.registry, s.session_id, None);
    let remote = MockSftpSession::new()
        .with_lstat_rule(|p| {
            (p == "/t/denied").then(|| Err(SshError::SftpPermissionDenied("denied".into())))
        })
        .with_lstat_rule(|p| {
            (p == "/t/closed").then(|| Err(SshError::SessionClosed("connection closed".into())))
        })
        .with_lstat_rule(|p| (p == "/t/link").then(|| Ok(lstat_entry(p, false, true))));
    put(&remote, "/t/file", b"x".to_vec());
    s.session.set_sftp_for_tests(Box::new(remote)).await;

    let ask = |path: &'static str| list::exists_impl(&s.session, &channel, path);
    assert!(ask("/t/file").await.unwrap());
    assert!(ask("/t/link").await.unwrap());
    assert!(!ask("/t/missing").await.unwrap());
    let err = ask("/t/denied").await.expect_err("permission error");
    assert_eq!(err.code, Some("SSH_SFTP_PERMISSION_DENIED"));
    let err = ask("/t/closed").await.expect_err("closed connection");
    assert_eq!(err.code, Some("SSH_SESSION_CLOSED"));
}

/// AC 4: a link without a target exists (the check does not follow links).
#[cfg(unix)]
#[tokio::test]
async fn test_2270_a_link_without_a_target_counts_as_existing() {
    let s = setup().await;
    let channel = BrowserChannel::for_tests(&s.registry, s.session_id, None);
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("dangling");
    std::os::unix::fs::symlink(dir.path().join("nowhere"), &link).unwrap();
    s.session
        .set_sftp_for_tests(Box::new(LocalFileSession::new()))
        .await;

    let link_path = link.to_str().unwrap();
    let target_path = dir.path().join("nowhere");
    assert!(list::exists_impl(&s.session, &channel, link_path)
        .await
        .unwrap());
    assert!(
        !list::exists_impl(&s.session, &channel, target_path.to_str().unwrap())
            .await
            .unwrap()
    );
    // And the upload does not write through it.
    let local = granted_file(&s, "x.txt", b"neu");
    let err = upload_with(
        &s,
        &local,
        dir.path().join("dangling").to_str().unwrap(),
        false,
    )
    .await
    .expect_err("the name is taken");
    assert_eq!(err.code, Some("SSH_SFTP_ALREADY_EXISTS"));
    assert!(!dir.path().join("nowhere").exists());
}

/// AC 5: in a folder upload a file that appeared after the check (and is not
/// on the confirmed list) is reported, not overwritten.
#[tokio::test]
async fn test_2270_folder_upload_does_not_overwrite_a_file_that_appeared_later() {
    let s = setup().await;
    let src = tempfile::tempdir().unwrap();
    let folder = src.path().join("proj");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("new.txt"), b"neu").unwrap();
    std::fs::write(folder.join("late.txt"), b"neu").unwrap();
    s.grants.grant(s.session_id, vec![folder.clone()]);
    let root = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        folder.to_str().unwrap(),
    )
    .unwrap();
    let snapshot = s.grants.snapshot(s.session_id, None);
    // `late.txt` is on the server, but the check does not see it yet.
    let remote = MockSftpSession::new().with_dir("/t").with_lstat_rule(|p| {
        (p == "/t/proj/late.txt").then(|| {
            Err(SshError::SftpNoSuchFile(
                "free at the time of the check".into(),
            ))
        })
    });
    put(&remote, "/t/proj/late.txt", b"alt".to_vec());
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let channel = BrowserChannel::for_tests(&s.registry, s.session_id, None);

    let summary = folder_upload::upload_folder_impl(
        &s.emitter,
        &s.session,
        &channel,
        s.session_id,
        &snapshot,
        &root,
        "/t",
        &HashMap::new(),
    )
    .await
    .unwrap();

    assert_eq!(remote.file_content("/t/proj/late.txt").unwrap(), b"alt");
    assert_eq!(remote.file_content("/t/proj/new.txt").unwrap(), b"neu");
    assert_eq!(summary.files_uploaded, 1);
    assert_eq!(summary.failed.len(), 1, "{summary:?}");
    assert_eq!(summary.failed[0].path, "late.txt");
}

/// A failed check in a folder upload is reported for that file; the file is
/// neither uploaded nor replaced.
#[tokio::test]
async fn test_2270_folder_upload_reports_a_failed_check_and_uploads_nothing_there() {
    let s = setup().await;
    let src = tempfile::tempdir().unwrap();
    let folder = src.path().join("proj");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), b"neu").unwrap();
    s.grants.grant(s.session_id, vec![folder.clone()]);
    let root = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        folder.to_str().unwrap(),
    )
    .unwrap();
    let snapshot = s.grants.snapshot(s.session_id, None);
    // `keep` makes the target folder one that exists.
    let remote = MockSftpSession::new()
        .with_dir("/t")
        .with_file("/t/proj/keep", b"x".to_vec())
        .with_lstat_rule(|p| {
            (p == "/t/proj/a.txt").then(|| Err(SshError::SftpPermissionDenied("denied".into())))
        });
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let channel = BrowserChannel::for_tests(&s.registry, s.session_id, None);

    let summary = folder_upload::upload_folder_impl(
        &s.emitter,
        &s.session,
        &channel,
        s.session_id,
        &snapshot,
        &root,
        "/t",
        &HashMap::new(),
    )
    .await
    .unwrap();

    assert_eq!(summary.files_uploaded, 0);
    assert_eq!(summary.failed.len(), 1, "{summary:?}");
    assert!(remote.file_content("/t/proj/a.txt").is_none());
}

/// A link at the path of a folder the upload would create or reuse is a
/// conflict (it is not followed): nothing is written below it.
#[tokio::test]
async fn test_2270_folder_upload_treats_a_link_as_a_folder_path_conflict() {
    let s = setup().await;
    let src = tempfile::tempdir().unwrap();
    let folder = src.path().join("proj");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), b"neu").unwrap();
    s.grants.grant(s.session_id, vec![folder.clone()]);
    let root = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        folder.to_str().unwrap(),
    )
    .unwrap();
    let snapshot = s.grants.snapshot(s.session_id, None);
    // `/t/proj` is a link to a folder: `stat` would say "folder", `lstat` "link".
    let remote = MockSftpSession::new()
        .with_dir("/t")
        .with_dir("/t/proj")
        .with_lstat_rule(|p| (p == "/t/proj").then(|| Ok(lstat_entry(p, false, true))));
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let channel = BrowserChannel::for_tests(&s.registry, s.session_id, None);

    let result = folder_upload::upload_folder_impl(
        &s.emitter,
        &s.session,
        &channel,
        s.session_id,
        &snapshot,
        &root,
        "/t",
        &HashMap::new(),
    )
    .await;

    let wrote = remote.calls().iter().any(|c| c.contains("exclusive_write"));
    assert!(!wrote, "nothing is written through the link");
    assert!(remote.file_content("/t/proj/a.txt").is_none());
    let err = result.expect_err("the link is a conflict");
    assert_eq!(err.code, Some("SFTP_TARGET_IS_A_FILE"));
}

/// Uploads the local folder `proj` (with `sub/a.txt`) to `/t` against `remote`.
async fn upload_proj_with_sub(
    s: &Setup,
    remote: &MockSftpSession,
) -> CommandResult<app_logic::folder_upload::FolderUploadSummary> {
    let src = tempfile::tempdir().unwrap();
    let folder = src.path().join("proj");
    std::fs::create_dir_all(folder.join("sub")).unwrap();
    std::fs::write(folder.join("sub").join("a.txt"), b"neu").unwrap();
    s.grants.grant(s.session_id, vec![folder.clone()]);
    let root = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        folder.to_str().unwrap(),
    )
    .unwrap();
    let snapshot = s.grants.snapshot(s.session_id, None);
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let channel = BrowserChannel::for_tests(&s.registry, s.session_id, None);
    folder_upload::upload_folder_impl(
        &s.emitter,
        &s.session,
        &channel,
        s.session_id,
        &snapshot,
        &root,
        "/t",
        &HashMap::new(),
    )
    .await
}

/// A folder the upload created that becomes a link afterwards is not written
/// through: the folder is checked again before the file is created in it,
/// with the canonical path or, without one, the `lstat` chain.
#[tokio::test]
async fn test_2270_folder_upload_does_not_write_into_a_folder_that_became_a_link() {
    // No canonical answers: `/t/proj/sub` is free for the first `lstat`
    // (the MKDIR) and a link for every later one.
    let s = setup().await;
    let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = seen.clone();
    let remote = MockSftpSession::new()
        .with_dir("/t")
        .with_file("/t/proj/keep", b"x".to_vec())
        .with_lstat_rule(move |p| {
            (p == "/t/proj/sub").then(|| {
                if counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    Err(SshError::SftpNoSuchFile(p.to_string()))
                } else {
                    Ok(lstat_entry(p, false, true))
                }
            })
        });
    let summary = upload_proj_with_sub(&s, &remote).await.unwrap();
    assert_eq!(summary.files_uploaded, 0, "{summary:?}");
    assert_eq!(summary.failed.len(), 1, "{summary:?}");
    assert_eq!(summary.failed[0].path, "sub/a.txt", "{summary:?}");
    assert!(remote
        .calls()
        .iter()
        .all(|c| !c.contains("exclusive_write")));
    assert!(remote.file_content("/t/proj/sub/a.txt").is_none());

    // A server that resolves links: the canonical path of the folder differs.
    let s = setup().await;
    let remote = MockSftpSession::new()
        .with_dir("/t")
        .with_file("/t/proj/keep", b"x".to_vec())
        .with_real_path("/t", "/t")
        .with_real_path("/t/proj", "/t/proj")
        .with_real_path("/t/proj/sub", "/elsewhere/sub");
    let summary = upload_proj_with_sub(&s, &remote).await.unwrap();
    assert_eq!(summary.files_uploaded, 0, "{summary:?}");
    assert_eq!(summary.failed.len(), 1, "{summary:?}");
    assert!(remote
        .calls()
        .iter()
        .all(|c| !c.contains("exclusive_write")));

    // Unchanged tree: uploaded.
    let s = setup().await;
    let remote = MockSftpSession::new()
        .with_dir("/t")
        .with_file("/t/proj/keep", b"x".to_vec())
        .with_real_path("/t", "/t")
        .with_real_path("/t/proj", "/t/proj")
        .with_real_path("/t/proj/sub", "/t/proj/sub");
    let summary = upload_proj_with_sub(&s, &remote).await.unwrap();
    assert_eq!(summary.files_uploaded, 1, "{summary:?}");
}

/// A link the upload meets when it creates a subfolder is not followed either:
/// the folder it would create the subfolder in is checked before the MKDIR.
#[tokio::test]
async fn test_2270_folder_upload_does_not_create_a_subfolder_in_a_linked_folder() {
    let s = setup().await;
    let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = seen.clone();
    let remote = MockSftpSession::new()
        .with_dir("/t")
        .with_file("/t/proj/keep", b"x".to_vec())
        .with_lstat_rule(move |p| {
            (p == "/t/proj").then(|| {
                // A folder when it is looked up and checked, a link later.
                if counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                    Ok(lstat_entry(p, true, false))
                } else {
                    Ok(lstat_entry(p, false, true))
                }
            })
        });
    let summary = upload_proj_with_sub(&s, &remote).await.unwrap();
    assert_eq!(summary.files_uploaded, 0, "{summary:?}");
    assert!(
        remote.calls().iter().all(|c| c != "create_dir /t/proj/sub"),
        "{:?}",
        remote.calls()
    );
}

/// The partial file is removed only when no other user can swap a folder
/// above it between the checks and the `REMOVE`: every folder is owned by
/// root or the file's owner and is not writable by group or others (sticky
/// aside). Anything else, or an owner or mode the server does not report,
/// keeps the file and names it.
#[tokio::test]
async fn test_2270_cleanup_removes_only_below_folders_nobody_else_can_change() {
    // (file uid, folder uid, folder mode, removed)
    let cases: [(u32, Option<u32>, u32, bool); 9] = [
        (0, Some(0), 0o755, true),
        (0, Some(0), 0o1777, true),
        (0, Some(0), 0o777, false),
        (0, Some(0), 0o775, false),
        (0, Some(0), 0o757, false),
        (0, Some(1000), 0o755, false),
        (0, None, 0o755, false),
        // The upload ran as a user: a folder of that user or of root is fine,
        // one of another user is not.
        (1000, Some(1000), 0o755, true),
        (1000, Some(1001), 0o755, false),
    ];
    for (file_uid, uid, permissions, removed) in cases {
        let s = setup().await;
        let remote = s
            .remote
            .clone()
            .with_write_failure_containing("fail")
            .with_lstat_rule(move |p| match p {
                "/t" => Some(Ok(RemoteEntry {
                    uid,
                    permissions,
                    ..lstat_entry(p, true, false)
                })),
                "/t/fail.txt" => Some(Ok(RemoteEntry {
                    uid: Some(file_uid),
                    ..lstat_entry(p, false, false)
                })),
                _ => None,
            });
        s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
        let local = granted_file(&s, "fail.txt", b"neu");
        upload_with(&s, &local, "/t/fail.txt", false)
            .await
            .expect_err("write fails");
        let label = format!("file uid {file_uid}, folder uid {uid:?}, mode {permissions:o}");
        assert_eq!(
            remote.file_content("/t/fail.txt").is_none(),
            removed,
            "{label}"
        );
        assert_eq!(
            remote.calls().iter().any(|c| c.starts_with("remove")),
            removed,
            "{label}"
        );
        assert_eq!(
            finished_ends(&s)[0].get("incompleteRemotePath").is_none(),
            removed,
            "{label}"
        );
    }
}

/// The target folder is replaced between its `MKDIR` and the first request for
/// its canonical path: the expected path comes from the folder above, so the
/// replacement does not match and nothing is written.
#[tokio::test]
async fn test_2270_folder_upload_does_not_accept_a_replaced_target_folder() {
    let s = setup().await;
    let remote = MockSftpSession::new()
        .with_dir("/t")
        .with_real_path("/t", "/t")
        .with_real_path("/t/proj", "/elsewhere/proj")
        .with_real_path("/t/proj/sub", "/elsewhere/proj/sub");

    let err = upload_proj_with_sub(&s, &remote)
        .await
        .expect_err("the target folder leads elsewhere");

    assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"));
    let calls = remote.calls();
    assert!(calls.iter().any(|c| c == "create_dir /t/proj"), "{calls:?}");
    assert!(
        calls
            .iter()
            .all(|c| !c.contains("exclusive_write") && c != "create_dir /t/proj/sub"),
        "{calls:?}"
    );
}

/// The reference for the cleanup is the owner the file had right after it was
/// created: another user who puts an entry of their own at the name, below a
/// folder of their own, cannot make the app remove it.
#[tokio::test]
async fn test_2270_cleanup_compares_with_the_owner_at_the_create() {
    // (owner of the folder, owner of the name at the cleanup)
    for (folder_uid, later_uid) in [(2000, 2000), (0, 2000), (2000, 1000)] {
        let s = setup().await;
        let looked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let remote = s
            .remote
            .clone()
            .with_write_failure_containing("fail")
            .with_lstat_rule(move |p| {
                let owned = |uid, is_dir| {
                    Some(Ok(RemoteEntry {
                        uid: Some(uid),
                        permissions: 0o755,
                        ..lstat_entry(p, is_dir, false)
                    }))
                };
                match p {
                    "/t" => owned(folder_uid, true),
                    "/t/fail.txt" => {
                        let first = looked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
                        owned(if first { 1000 } else { later_uid }, false)
                    }
                    _ => None,
                }
            });
        s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
        let local = granted_file(&s, "fail.txt", b"neu");
        upload_with(&s, &local, "/t/fail.txt", false)
            .await
            .expect_err("write fails");
        let label = format!("folder {folder_uid}, name {later_uid}");
        assert!(remote.file_content("/t/fail.txt").is_some(), "{label}");
        assert_eq!(finished_ends(&s)[0]["incompleteRemotePath"], "/t/fail.txt");
    }
}

/// Uploads one file with elevated rights against a server whose open fails
/// with `error`: the audit lines and the finished event's `end`.
async fn elevated_open_failure(
    error: fn() -> SshError,
    overwrite: bool,
) -> (Vec<String>, serde_json::Value) {
    let s = setup().await;
    let remote = MockSftpSession::new().with_writer_open_error(error);
    s.registry.insert_for_tests(
        s.session_id,
        ElevatedSftp::new("root".to_string(), Box::new(remote)),
    );
    let local = granted_file(&s, "up.bin", b"new");
    let channel = BrowserChannel::for_tests(&s.registry, s.session_id, Some("root".to_string()));
    let granted = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        local.to_str().unwrap(),
    )
    .unwrap();
    let (logs, _capture) = capture_logs();
    upload_impl(
        &s.emitter,
        &s.session,
        &channel,
        s.session_id,
        &granted,
        "/t/up.bin",
        overwrite.then(Default::default).as_ref(),
    )
    .await
    .expect_err("the open fails");
    let lines = logs
        .audit_lines("upload", "/t/up.bin")
        .iter()
        .map(|line| format!("ok={}", line.get("ok").cloned().unwrap_or_default()))
        .collect();
    let end = s
        .emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .find(|(name, _)| name == "sftp-transfer-finished")
        .map(|(_, payload)| payload["end"].clone())
        .unwrap_or_default();
    (lines, end)
}

/// An open the server refuses still has its audit line, and no file is named.
#[tokio::test]
async fn test_2270_a_refused_elevated_open_is_audited_and_names_no_file() {
    let refusals: [fn() -> SshError; 3] = [
        || SshError::SftpRefused("failure".into()),
        || SshError::SftpPermissionDenied("denied".into()),
        || SshError::SftpNoSuchFile("no parent".into()),
    ];
    for error in refusals {
        for overwrite in [false, true] {
            let (lines, end) = elevated_open_failure(error, overwrite).await;
            let label = format!("{} overwrite {overwrite}", error());
            assert_eq!(lines, ["ok=false"], "{label}");
            assert_eq!(end["state"], "failed", "{label}: {end}");
            assert!(end["incompleteRemotePath"].is_null(), "{label}: {end}");
        }
    }
    // A taken name: no row (the overwrite preview answers it), but audited.
    let (lines, end) =
        elevated_open_failure(|| SshError::SftpAlreadyExists("/t/up.bin".into()), false).await;
    assert_eq!(lines, ["ok=false"]);
    assert!(end.is_null(), "{end}");
}

/// An open that got no answer may have created or emptied the file: audit
/// line, and the row names the file.
#[tokio::test]
async fn test_2270_an_unanswered_elevated_open_is_audited_and_names_the_file() {
    let unanswered: [fn() -> SshError; 3] = [
        || SshError::Timeout,
        || SshError::ChannelError("request timed out".into()),
        || SshError::SessionClosed("connection lost".into()),
    ];
    for error in unanswered {
        for overwrite in [false, true] {
            let (lines, end) = elevated_open_failure(error, overwrite).await;
            let label = format!("{} overwrite {overwrite}", error());
            assert_eq!(lines, ["ok=false"], "{label}");
            assert_eq!(end["incompleteRemotePath"], "/t/up.bin", "{label}: {end}");
        }
    }
}

/// Elevated mode ends after the command got its channel and before the open:
/// the request never leaves the app, so there is no audit line and no file is
/// named.
#[tokio::test]
async fn test_2270_an_elevated_open_revoked_before_it_is_sent_changes_nothing() {
    for overwrite in [false, true] {
        let s = setup().await;
        let remote = MockSftpSession::new().with_file("/t/up.bin", b"old".to_vec());
        s.registry.insert_for_tests(
            s.session_id,
            ElevatedSftp::new("root".to_string(), Box::new(remote.clone())),
        );
        let slot = s
            .registry
            .slot(s.session_id, &crate::test_support::elevation::access())
            .expect("elevated channel");
        let revoking = slot.clone();
        slot.set_before_operation_hook(Box::new(move || revoking.mark_revoked()));
        let local = granted_file(&s, "up.bin", b"new");
        let channel =
            BrowserChannel::for_tests(&s.registry, s.session_id, Some("root".to_string()));
        let granted = authorize_local_path(
            &s.sessions,
            &s.grants,
            s.edit_root(),
            s.session_id,
            local.to_str().unwrap(),
        )
        .unwrap();
        let (logs, _capture) = capture_logs();

        upload_impl(
            &s.emitter,
            &s.session,
            &channel,
            s.session_id,
            &granted,
            "/t/up.bin",
            overwrite.then(Default::default).as_ref(),
        )
        .await
        .expect_err("revoked");

        assert!(slot.is_revoked(), "overwrite {overwrite}");
        assert!(remote.calls().is_empty(), "{:?}", remote.calls());
        assert!(logs.audit_lines("upload", "/t/up.bin").is_empty());
        let ends = finished_ends(&s);
        assert_eq!(ends.len(), 1, "overwrite {overwrite}");
        assert_eq!(ends[0]["state"], "failed", "{}", ends[0]);
        assert!(ends[0]["incompleteRemotePath"].is_null(), "{}", ends[0]);
    }
}

/// An open the SFTP client refuses to send (a server limit) is handled the
/// same way.
#[tokio::test]
async fn test_2270_an_open_the_client_does_not_send_names_no_file() {
    for overwrite in [false, true] {
        let (lines, end) = elevated_open_failure(
            || SshError::ChannelError("handle limit reached".into()).into_unsent_open(),
            overwrite,
        )
        .await;
        assert!(lines.is_empty(), "overwrite {overwrite}: {lines:?}");
        assert_eq!(end["state"], "failed", "{end}");
        assert!(end["incompleteRemotePath"].is_null(), "{end}");
    }
}
