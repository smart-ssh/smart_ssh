//! Issue #2270: with elevated rights a folder is uploaded only where no user
//! but root and the target user can write, and no link leads there.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use app_logic::folder_upload::FolderUploadSummary;
use app_logic::sftp_ops::UPLOAD_FOLDER_NOT_PRIVATE;
use ssh_manager_core::ssh::mock::{lstat_entry, MockSftpSession};
use ssh_manager_core::ssh::{RemoteEntry, SshError};

use super::local_path_tests::{setup, Setup};
use super::*;
use crate::commands::elevation::BrowserChannel;
use crate::elevated_sftp::ElevatedSftp;

fn folder(path: &str, uid: u32, mode: u32) -> RemoteEntry {
    RemoteEntry {
        uid: Some(uid),
        permissions: mode,
        ..lstat_entry(path, true, false)
    }
}

/// `mock` answering `lstat` of `path` with a folder of `uid` and `mode`.
fn with_folder(mock: MockSftpSession, path: &'static str, uid: u32, mode: u32) -> MockSftpSession {
    mock.with_lstat_rule(move |p| (p == path).then(|| Ok(folder(p, uid, mode))))
}

/// A server with the destination `/home/dest`, the target folder of an earlier
/// upload and its subfolder; what the rules do not override is root's, `0755`.
fn server() -> MockSftpSession {
    MockSftpSession::new()
        .with_file("/home/dest/proj/sub/keep", b"x".to_vec())
        .with_file(
            "/etc/passwd",
            b"root:x:0:0::/root:/bin/sh\ndeploy:x:1000:1000::/h:/bin/sh\n".to_vec(),
        )
}

struct Run {
    s: Setup,
    remote: MockSftpSession,
    _src: tempfile::TempDir,
    root: GrantedLocalPath,
}

impl Run {
    /// The local folder `proj` with `sub/a.txt`, `remote` behind the elevated
    /// channel of `user`.
    async fn new(remote: MockSftpSession, user: &str) -> Self {
        let s = setup().await;
        let src = tempfile::tempdir().unwrap();
        let local = src.path().join("proj");
        std::fs::create_dir_all(local.join("sub")).unwrap();
        std::fs::write(local.join("sub").join("a.txt"), b"neu").unwrap();
        s.grants.grant(s.session_id, vec![local.clone()]);
        let root = authorize_local_path(
            &s.sessions,
            &s.grants,
            s.edit_root(),
            s.session_id,
            local.to_str().unwrap(),
        )
        .unwrap();
        s.registry.insert_for_tests(
            s.session_id,
            ElevatedSftp::new(user.to_string(), Box::new(remote.clone())),
        );
        Run {
            s,
            remote,
            _src: src,
            root,
        }
    }

    fn channel(&self, user: &str) -> BrowserChannel {
        BrowserChannel::for_tests(&self.s.registry, self.s.session_id, Some(user.to_string()))
    }

    async fn upload(&self, user: &str) -> CommandResult<FolderUploadSummary> {
        self.upload_to(user, "/home/dest").await
    }

    async fn upload_to(&self, user: &str, destination: &str) -> CommandResult<FolderUploadSummary> {
        let snapshot = self.s.grants.snapshot(self.s.session_id, None);
        folder_upload::upload_folder_impl(
            &self.s.emitter,
            &self.s.session,
            &self.channel(user),
            self.s.session_id,
            &snapshot,
            &self.root,
            destination,
            &HashMap::new(),
        )
        .await
    }

    async fn preview(&self, user: &str) -> CommandResult<()> {
        self.preview_of(user, "/home/dest").await
    }

    async fn preview_of(&self, user: &str, destination: &str) -> CommandResult<()> {
        let snapshot = self.s.grants.snapshot(self.s.session_id, None);
        folder_upload::preview_impl(
            &self.s.session,
            &self.channel(user),
            &snapshot,
            &self.root,
            destination,
        )
        .await
        .map(|_| ())
    }

    fn wrote_anything(&self) -> bool {
        self.remote
            .calls()
            .iter()
            .any(|c| c.starts_with("create_") || c.contains("write"))
    }
}

async fn assert_refused(remote: MockSftpSession, user: &str, label: &str) {
    let run = Run::new(remote, user).await;
    let preview = run.preview(user).await.expect_err(label);
    assert_eq!(preview.code, Some(UPLOAD_FOLDER_NOT_PRIVATE), "{label}");
    let upload = run.upload(user).await.expect_err(label);
    assert_eq!(upload.code, Some(UPLOAD_FOLDER_NOT_PRIVATE), "{label}");
    assert!(!run.wrote_anything(), "{label}: {:?}", run.remote.calls());
}

async fn assert_uploaded(remote: MockSftpSession, user: &str, label: &str) {
    let run = Run::new(remote, user).await;
    run.preview(user).await.expect(label);
    let summary = run.upload(user).await.expect(label);
    assert_eq!(summary.files_uploaded, 1, "{label}: {summary:?}");
}

#[tokio::test]
async fn test_2270_elevated_folder_upload_refuses_folders_another_user_can_write_to() {
    // (folder, owner, mode): each alone is enough to refuse.
    for (path, uid, mode) in [
        // Above the destination.
        ("/", 0, 0o775),
        ("/home", 0, 0o777),
        ("/home", 2000, 0o755),
        // The destination: the sticky bit does not help, others write there.
        ("/home/dest", 0, 0o775),
        ("/home/dest", 0, 0o757),
        ("/home/dest", 0, 0o1777),
        ("/home/dest", 2000, 0o755),
        // An existing target folder and subfolder.
        ("/home/dest/proj", 0, 0o1777),
        ("/home/dest/proj", 2000, 0o755),
        ("/home/dest/proj/sub", 0, 0o775),
        ("/home/dest/proj/sub", 2000, 0o700),
    ] {
        let label = format!("{path} uid {uid} mode {mode:o}");
        assert_refused(with_folder(server(), path, uid, mode), "root", &label).await;
    }
    // No owner reported.
    let unknown = server().with_lstat_rule(|p| {
        (p == "/home/dest").then(|| {
            Ok(RemoteEntry {
                uid: None,
                ..folder(p, 0, 0o755)
            })
        })
    });
    assert_refused(unknown, "root", "unknown owner").await;
}

#[tokio::test]
async fn test_2270_elevated_folder_upload_refuses_a_destination_reached_over_a_link() {
    let linked =
        server().with_lstat_rule(|p| (p == "/home").then(|| Ok(lstat_entry(p, false, true))));
    assert_refused(linked, "root", "link above the destination").await;
}

#[tokio::test]
async fn test_2270_elevated_folder_upload_writes_where_only_root_and_the_target_user_can() {
    assert_uploaded(server(), "root", "root folders").await;
    // Sticky above the destination: others cannot rename what lies below.
    let sticky = with_folder(server(), "/home", 0, 0o1777);
    assert_uploaded(sticky, "root", "sticky ancestor").await;
    // The target user's own folders, resolved through the server's user list.
    let own = with_folder(server(), "/home/dest", 1000, 0o755);
    assert_uploaded(own, "deploy", "own folder").await;
    // The same folder for root, and another user's for `deploy`, are refused.
    let other = with_folder(server(), "/home/dest", 1000, 0o755);
    assert_refused(other, "root", "a user's folder, as root").await;
    let other = with_folder(server(), "/home/dest", 2000, 0o755);
    assert_refused(other, "deploy", "another user's folder").await;
    // A target user the server's list does not know.
    assert_refused(server(), "nobody-here", "unknown target user").await;
}

/// `path` is missing for its first `missing` lookups and group-writable after.
fn writable_later(mock: MockSftpSession, path: &'static str, missing: usize) -> MockSftpSession {
    let looked = Arc::new(AtomicUsize::new(0));
    mock.with_lstat_rule(move |p| {
        (p == path).then(|| {
            if looked.fetch_add(1, Ordering::SeqCst) < missing {
                Err(SshError::SftpNoSuchFile(p.to_string()))
            } else {
                Ok(folder(p, 0, 0o775))
            }
        })
    })
}

/// A folder that another user can write to only after the check at the start
/// (also one the upload just created) is not written into.
#[tokio::test]
async fn test_2270_elevated_folder_upload_checks_each_folder_again_before_writing() {
    // The target folder: missing for the check at the start and the lookup
    // before its `MKDIR`, writable for others right after.
    let remote = writable_later(
        MockSftpSession::new().with_file("/home/dest/keep", b"x".to_vec()),
        "/home/dest/proj",
        2,
    );
    let run = Run::new(remote, "root").await;
    let err = run.upload("root").await.expect_err("target folder");
    assert_eq!(err.code, Some(UPLOAD_FOLDER_NOT_PRIVATE));
    let calls = run.remote.calls();
    assert!(
        calls
            .iter()
            .all(|c| !c.contains("write") && c != "create_dir /home/dest/proj/sub"),
        "{calls:?}"
    );

    // A subfolder: the file in it fails, nothing is written.
    let remote = writable_later(
        MockSftpSession::new().with_file("/home/dest/proj/keep", b"x".to_vec()),
        "/home/dest/proj/sub",
        2,
    );
    let run = Run::new(remote, "root").await;
    let summary = run.upload("root").await.unwrap();
    assert_eq!(summary.files_uploaded, 0, "{summary:?}");
    assert_eq!(summary.failed.len(), 1, "{summary:?}");
    assert_eq!(
        summary.failed[0].error_code.as_deref(),
        Some(UPLOAD_FOLDER_NOT_PRIVATE),
        "{summary:?}"
    );
    assert!(run.remote.calls().iter().all(|c| !c.contains("write")));
}

/// On the normal channel the upload writes with the user's own rights: a
/// folder others can write to is no reason to refuse.
#[tokio::test]
async fn test_2270_the_ownership_rule_does_not_apply_without_elevation() {
    let remote = with_folder(server(), "/home/dest", 2000, 0o777);
    let run = Run::new(server(), "root").await;
    run.s
        .session
        .set_sftp_for_tests(Box::new(remote.clone()))
        .await;
    let snapshot = run.s.grants.snapshot(run.s.session_id, None);
    let channel = BrowserChannel::for_tests(&run.s.registry, run.s.session_id, None);
    let summary = folder_upload::upload_folder_impl(
        &run.s.emitter,
        &run.s.session,
        &channel,
        run.s.session_id,
        &snapshot,
        &run.root,
        "/home/dest",
        &HashMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(summary.files_uploaded, 1, "{summary:?}");
}

/// The file browser starts at `.` without a configured start folder: an
/// elevated upload there, or into a folder below it, follows the same
/// ownership rule as one into the absolute path.
#[tokio::test]
async fn test_2270_elevated_folder_upload_into_the_home_view_follows_the_ownership_rule() {
    let home = || {
        server()
            .with_real_path(".", "/home/dest")
            .with_file("/home/dest/inner/proj/sub/keep", b"x".to_vec())
    };
    for (destination, checked) in [
        (".", "/home/dest"),
        ("./", "/home/dest"),
        ("./inner", "/home/dest/inner"),
    ] {
        let run = Run::new(with_folder(home(), checked, 0, 0o755), "root").await;
        run.preview_of("root", destination)
            .await
            .expect(destination);
        let summary = run.upload_to("root", destination).await.expect(destination);
        assert_eq!(summary.files_uploaded, 1, "{destination}: {summary:?}");

        let run = Run::new(with_folder(home(), checked, 0, 0o775), "root").await;
        let preview = run
            .preview_of("root", destination)
            .await
            .expect_err(destination);
        assert_eq!(
            preview.code,
            Some(UPLOAD_FOLDER_NOT_PRIVATE),
            "{destination}"
        );
        let upload = run
            .upload_to("root", destination)
            .await
            .expect_err(destination);
        assert_eq!(
            upload.code,
            Some(UPLOAD_FOLDER_NOT_PRIVATE),
            "{destination}"
        );
        assert!(!run.wrote_anything(), "{:?}", run.remote.calls());
    }
}
