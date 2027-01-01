//! Issue #89: the file browser reads only local paths the user granted to
//! this session — picked in the backend's open dialog, dropped onto the
//! window (native event), or the session's own edit copy. Every test runs
//! the same steps the commands run (`authorize_local_path` + `upload_impl`,
//! `read_local_text_preview_impl`, `local_file_mtime_impl`,
//! `claim_dropped_paths_impl`) against a session with a mock SFTP channel.

use std::sync::Arc;

use async_trait::async_trait;

use ssh_manager_core::ssh::mock::MockSftpSession;
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, PtySize, SshError, SshTransport};

use app_logic::events::TestEmitter;
use app_logic::local_path_grants::{LocalPathGrants, LOCAL_PATH_NOT_GRANTED};
use app_logic::session::SessionManager;
use app_logic::state::SessionId;

use super::*;
use crate::commands::elevation::BrowserChannel;
use crate::elevated_sftp::ElevatedSftpRegistry;

struct NoTransport;
#[async_trait]
impl SshTransport for NoTransport {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        unreachable!("these tests run no command")
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

pub(super) struct Setup {
    pub(super) sessions: SessionManager,
    pub(super) registry: ElevatedSftpRegistry,
    pub(super) grants: LocalPathGrants,
    pub(super) session_id: SessionId,
    pub(super) session: Arc<Session>,
    pub(super) remote: MockSftpSession,
    pub(super) emitter: TestEmitter,
    /// Issue #134: this test's edit-copy root, never the real user cache.
    /// The guard removes it even when the test panics.
    pub(super) edit_root: tempfile::TempDir,
}

pub(super) async fn setup() -> Setup {
    let session = Arc::new(app_logic::test_support::session_with_transport(Box::new(
        NoTransport,
    )));
    let remote = MockSftpSession::new();
    session.set_sftp_for_tests(Box::new(remote.clone())).await;
    let sessions = SessionManager::new();
    let session_id = SessionId::new_v4();
    sessions.insert(session_id, session.clone());
    Setup {
        sessions,
        registry: ElevatedSftpRegistry::default(),
        grants: LocalPathGrants::new(),
        session_id,
        session,
        remote,
        emitter: TestEmitter::default(),
        edit_root: tempfile::tempdir().unwrap(),
    }
}

impl Setup {
    pub(super) fn edit_root(&self) -> Option<&std::path::Path> {
        Some(self.edit_root.path())
    }

    /// The edit-session directory of `session_id` below this test's root.
    fn edit_dir(&self, session_id: SessionId) -> std::path::PathBuf {
        edit_session_dir_in(self.edit_root(), session_id).unwrap()
    }

    pub(super) async fn upload(
        &self,
        local_path: &std::path::Path,
        remote_path: &str,
    ) -> CommandResult<()> {
        let channel = BrowserChannel::for_tests(&self.registry, self.session_id, None);
        // The same two steps as `sftp_upload`: grant check first, then the
        // transfer on the browser channel.
        let local_path = authorize_local_path(
            &self.sessions,
            &self.grants,
            self.edit_root(),
            self.session_id,
            local_path.to_str().unwrap(),
        )?;
        upload_impl(
            &self.emitter,
            &self.session,
            &channel,
            self.session_id,
            &local_path,
            remote_path,
            None,
        )
        .await
    }

    pub(super) fn transfer_events(&self) -> usize {
        self.emitter
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| {
                name.starts_with("sftp-transfer-") && name != "sftp-transfer-progress"
            })
            .count()
    }

    /// Simulates a native drop onto the window followed by this session's
    /// file browser claiming it.
    fn drop_and_claim(&self, paths: Vec<std::path::PathBuf>) -> Vec<String> {
        self.grants.record_drop(paths);
        claim_dropped_paths_impl(&self.sessions, &self.grants, self.session_id).unwrap()
    }
}

fn write(path: &std::path::Path, content: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// AC 1: a path neither picked, dropped nor an edit copy fails, and nothing
/// is read: no transfer starts and nothing reaches the server.
#[tokio::test]
async fn test_upload_of_a_path_outside_every_grant_fails_and_reads_nothing() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("id_ed25519");
    write(&secret, b"-----BEGIN OPENSSH PRIVATE KEY-----");

    let err = s.upload(&secret, "/tmp/stolen").await.unwrap_err();

    assert_eq!(err.message, LOCAL_PATH_NOT_GRANTED);
    assert_eq!(s.remote.file_content("/tmp/stolen"), None);
    assert!(
        s.remote.calls().is_empty(),
        "the channel must not be touched: {:?}",
        s.remote.calls()
    );
    assert_eq!(s.transfer_events(), 0, "no transfer may start");
}

#[tokio::test]
async fn test_upload_of_a_dropped_file_works() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    write(&file, b"dropped");

    let claimed = s.drop_and_claim(vec![file.clone()]);
    assert_eq!(claimed, vec![file.to_string_lossy().into_owned()]);
    s.upload(&file, "/srv/a.txt").await.unwrap();

    assert_eq!(
        s.remote.file_content("/srv/a.txt"),
        Some(b"dropped".to_vec())
    );
}

/// The open-dialog path grants the same way (`grant_for_live_session`).
#[tokio::test]
async fn test_upload_of_a_picked_file_works() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("picked.txt");
    write(&file, b"picked");

    let granted = grant_for_live_session(&s.sessions, &s.grants, s.session_id, vec![file.clone()]);
    assert_eq!(granted, vec![file.to_string_lossy().into_owned()]);
    s.upload(&file, "/srv/picked.txt").await.unwrap();

    assert_eq!(
        s.remote.file_content("/srv/picked.txt"),
        Some(b"picked".to_vec())
    );
}

#[tokio::test]
async fn test_a_pick_for_a_closed_session_grants_nothing() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("picked.txt");
    write(&file, b"picked");
    s.sessions.remove(s.session_id);

    let granted = grant_for_live_session(&s.sessions, &s.grants, s.session_id, vec![file.clone()]);

    assert!(granted.is_empty());
    assert!(s.grants.check(s.session_id, &file, None).is_err());
}

/// AC 3 (folder part, ADR 0113): a dropped folder becomes a granted root;
/// files below it may be read. Uploading the folder itself behaves as
/// before — reading a directory as a file fails.
#[tokio::test]
async fn test_a_dropped_folder_grants_the_files_below_it() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("project");
    let nested = folder.join("sub/config.yml");
    write(&nested, b"nested");

    s.drop_and_claim(vec![folder.clone()]);

    s.upload(&nested, "/srv/config.yml").await.unwrap();
    assert_eq!(
        s.remote.file_content("/srv/config.yml"),
        Some(b"nested".to_vec())
    );
    let folder_upload = s.upload(&folder, "/srv/project").await.unwrap_err();
    assert_ne!(
        folder_upload.message, LOCAL_PATH_NOT_GRANTED,
        "the dropped folder passes the grant check and fails as before"
    );
}

/// AC 2: `..` out of a granted root is rejected.
#[tokio::test]
async fn test_dot_dot_out_of_a_dropped_folder_is_rejected() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("project");
    write(&folder.join("a.txt"), b"a");
    write(&dir.path().join("secret.txt"), b"secret");
    s.drop_and_claim(vec![folder.clone()]);

    let escaping = folder.join("..").join("secret.txt");
    let err = s.upload(&escaping, "/srv/secret.txt").await.unwrap_err();

    assert_eq!(err.message, LOCAL_PATH_NOT_GRANTED);
    assert_eq!(s.remote.file_content("/srv/secret.txt"), None);
}

/// AC 2: a symlink inside a granted root that resolves outside of it is
/// rejected.
#[cfg(unix)]
#[tokio::test]
async fn test_a_symlink_out_of_a_dropped_folder_is_rejected() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let secret = dir.path().join("outside/id_ed25519");
    write(&secret, b"secret");
    std::os::unix::fs::symlink(&secret, folder.join("innocent.txt")).unwrap();
    s.drop_and_claim(vec![folder.clone()]);

    let err = s
        .upload(&folder.join("innocent.txt"), "/srv/innocent.txt")
        .await
        .unwrap_err();

    assert_eq!(err.message, LOCAL_PATH_NOT_GRANTED);
    assert_eq!(s.remote.file_content("/srv/innocent.txt"), None);
}

/// AC 4: the session's own edit copy can be re-uploaded; the edit copy of
/// another session is rejected.
#[tokio::test]
async fn test_edit_copy_of_the_own_session_uploads_and_of_another_session_is_rejected() {
    let s = setup().await;
    let own_dir = s.edit_dir(s.session_id);
    let own_copy = own_dir.join("nginx.conf");
    write(&own_copy, b"edited");
    let other_id = SessionId::new_v4();
    let other_dir = s.edit_dir(other_id);
    let other_copy = other_dir.join("nginx.conf");
    write(&other_copy, b"other");

    let own = s.upload(&own_copy, "/etc/nginx.conf").await;
    let other = s.upload(&other_copy, "/etc/other.conf").await;

    own.unwrap();
    assert_eq!(
        s.remote.file_content("/etc/nginx.conf"),
        Some(b"edited".to_vec())
    );
    assert_eq!(other.unwrap_err().message, LOCAL_PATH_NOT_GRANTED);
    assert_eq!(s.remote.file_content("/etc/other.conf"), None);
}

/// AC 5: the overwrite preview enforces the same rule.
#[tokio::test]
async fn test_read_local_text_preview_enforces_the_grants() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let dropped = dir.path().join("a.txt");
    let secret = dir.path().join("id_ed25519");
    write(&dropped, b"hello");
    write(&secret, b"secret");
    s.drop_and_claim(vec![dropped.clone()]);

    let ok = read_local_text_preview_impl(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        dropped.to_str().unwrap(),
    )
    .await
    .unwrap();
    let err = read_local_text_preview_impl(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        secret.to_str().unwrap(),
    )
    .await
    .unwrap_err();

    assert_eq!(ok.text.as_deref(), Some("hello"));
    assert_eq!(err.message, LOCAL_PATH_NOT_GRANTED);
}

/// AC 5: the edit-session poll enforces the same rule; a refused path
/// yields the same `None` as a missing one.
#[tokio::test]
async fn test_local_file_mtime_enforces_the_grants() {
    let s = setup().await;
    let own_dir = s.edit_dir(s.session_id);
    let own_copy = own_dir.join("a.conf");
    write(&own_copy, b"x");
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("id_ed25519");
    write(&secret, b"secret");

    let granted = local_file_mtime_impl(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        own_copy.to_str().unwrap(),
    )
    .await;
    let refused = local_file_mtime_impl(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        secret.to_str().unwrap(),
    )
    .await;
    let missing = local_file_mtime_impl(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        own_dir.join("gone.conf").to_str().unwrap(),
    )
    .await;

    assert!(granted.is_some());
    assert!(refused.is_none());
    assert!(missing.is_none());
}

/// AC 6: after disconnect, previously granted paths are rejected — the
/// disconnect sequence removes the session and its grants.
#[tokio::test]
async fn test_after_disconnect_granted_paths_are_rejected() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    write(&file, b"x");
    s.drop_and_claim(vec![file.clone()]);
    assert!(authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        file.to_str().unwrap()
    )
    .is_ok());

    s.registry.remove_session(&s.sessions, s.session_id);
    s.grants.remove_session(s.session_id);

    let err = s.upload(&file, "/srv/a.txt").await.unwrap_err();
    assert_eq!(err.message, LOCAL_PATH_NOT_GRANTED);
    assert!(read_local_text_preview_impl(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        file.to_str().unwrap()
    )
    .await
    .is_err());
    assert!(local_file_mtime_impl(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        file.to_str().unwrap()
    )
    .await
    .is_none());
}

/// A grant that outlives its session (e.g. granted in the moment of a
/// disconnect) still does not count: every reader requires the session.
#[tokio::test]
async fn test_a_grant_without_its_session_does_not_count() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    write(&file, b"x");
    s.drop_and_claim(vec![file.clone()]);

    s.sessions.remove(s.session_id);

    let err = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        file.to_str().unwrap(),
    )
    .unwrap_err();
    assert_eq!(err.message, LOCAL_PATH_NOT_GRANTED);
}

#[tokio::test]
async fn test_claiming_a_drop_for_an_unknown_session_fails_and_keeps_nothing() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    write(&file, b"x");
    s.grants.record_drop(vec![file.clone()]);

    let unknown = SessionId::new_v4();
    assert!(claim_dropped_paths_impl(&s.sessions, &s.grants, unknown).is_err());
    assert!(s.grants.check(unknown, &file, None).is_err());
}

// ---- Issue #128: folder upload -------------------------------------------

mod folder_upload_tests {
    use std::collections::HashMap;
    use std::path::Path;

    use app_logic::folder_upload::{FolderUploadSummary, SkipReason};
    use ssh_transport::LocalFileSession;

    use super::*;
    use crate::commands::sftp::folder_upload::{
        local_paths_are_folders, preview_impl, upload_folder_impl,
    };

    /// A setup whose remote side is the real local file system (below a
    /// temp dir), so folder structure and contents can be compared.
    async fn setup_fs() -> Setup {
        let s = setup().await;
        s.session
            .set_sftp_for_tests(Box::new(LocalFileSession::new()))
            .await;
        s
    }

    impl Setup {
        fn grant_folder(&self, folder: &Path) {
            self.grants
                .grant(self.session_id, vec![folder.to_path_buf()]);
        }

        async fn folder_preview(
            &self,
            folder: &Path,
            remote_dir: &Path,
        ) -> CommandResult<app_logic::folder_upload::FolderUploadPreview> {
            let channel = BrowserChannel::for_tests(&self.registry, self.session_id, None);
            let root = authorize_local_path(
                &self.sessions,
                &self.grants,
                self.edit_root(),
                self.session_id,
                folder.to_str().unwrap(),
            )?;
            let snap = self.grants.snapshot(self.session_id, None);
            preview_impl(
                &self.session,
                &channel,
                &snap,
                &root,
                remote_dir.to_str().unwrap(),
            )
            .await
        }

        async fn folder_upload(
            &self,
            folder: &Path,
            remote_dir: &Path,
            confirmed: &[String],
        ) -> CommandResult<FolderUploadSummary> {
            let channel = BrowserChannel::for_tests(&self.registry, self.session_id, None);
            let root = authorize_local_path(
                &self.sessions,
                &self.grants,
                self.edit_root(),
                self.session_id,
                folder.to_str().unwrap(),
            )?;
            let snap = self.grants.snapshot(self.session_id, None);
            let confirmed: HashMap<String, _> = confirmed
                .iter()
                .map(|path| (path.clone(), Default::default()))
                .collect();
            upload_folder_impl(
                &self.emitter,
                &self.session,
                &channel,
                self.session_id,
                &snap,
                &root,
                remote_dir.to_str().unwrap(),
                &confirmed,
            )
            .await
        }
    }

    fn remote_str(p: &Path) -> String {
        p.to_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn test_nested_folder_is_recreated_with_identical_contents() {
        let s = setup_fs().await;
        let local = tempfile::tempdir().unwrap();
        let folder = local.path().join("proj");
        write(&folder.join("a.txt"), b"alpha");
        write(&folder.join("sub/b.bin"), &[0u8, 1, 2, 255]);
        write(&folder.join("sub/deep/c.txt"), b"gamma");
        std::fs::create_dir_all(folder.join("empty")).unwrap();
        s.grant_folder(&folder);
        let remote = tempfile::tempdir().unwrap();

        let summary = s.folder_upload(&folder, remote.path(), &[]).await.unwrap();

        let r = remote.path().join("proj");
        assert_eq!(std::fs::read(r.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(
            std::fs::read(r.join("sub/b.bin")).unwrap(),
            vec![0u8, 1, 2, 255]
        );
        assert_eq!(std::fs::read(r.join("sub/deep/c.txt")).unwrap(), b"gamma");
        assert!(r.join("empty").is_dir(), "an empty folder is created empty");
        assert_eq!(summary.files_uploaded, 3);
        assert_eq!(summary.folders_created, 4); // proj, sub, deep, empty = proj + 3
        assert!(summary.failed.is_empty() && summary.skipped.is_empty());
        assert_eq!(s.transfer_events(), 6, "one started/finished pair per file");
    }

    #[tokio::test]
    async fn test_empty_folder_creates_an_empty_remote_folder() {
        let s = setup_fs().await;
        let local = tempfile::tempdir().unwrap();
        let folder = local.path().join("nothing");
        std::fs::create_dir_all(&folder).unwrap();
        s.grant_folder(&folder);
        let remote = tempfile::tempdir().unwrap();

        let summary = s.folder_upload(&folder, remote.path(), &[]).await.unwrap();

        assert!(remote.path().join("nothing").is_dir());
        assert_eq!(summary.files_uploaded, 0);
    }

    #[tokio::test]
    async fn test_folder_outside_every_grant_is_refused_before_anything_happens() {
        let s = setup_fs().await;
        let local = tempfile::tempdir().unwrap();
        let folder = local.path().join("proj");
        write(&folder.join("a.txt"), b"a");
        let remote = tempfile::tempdir().unwrap();

        let err = s
            .folder_upload(&folder, remote.path(), &[])
            .await
            .unwrap_err();

        assert_eq!(err.message, LOCAL_PATH_NOT_GRANTED);
        assert!(!remote.path().join("proj").exists());
        assert_eq!(s.transfer_events(), 0);
    }

    /// A link out of the root is skipped and its target (a canary) never
    /// reaches the server.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_symlink_out_of_the_root_is_skipped_and_its_target_never_read() {
        use std::os::unix::fs::symlink;
        let s = setup_fs().await;
        let local = tempfile::tempdir().unwrap();
        let folder = local.path().join("proj");
        let outside = local.path().join("outside");
        write(&folder.join("ok.txt"), b"ok");
        write(&outside.join("canary.txt"), b"CANARY");
        symlink(outside.join("canary.txt"), folder.join("link.txt")).unwrap();
        symlink(&outside, folder.join("linkdir")).unwrap();
        s.grant_folder(&folder);
        let remote = tempfile::tempdir().unwrap();

        let summary = s.folder_upload(&folder, remote.path(), &[]).await.unwrap();

        let r = remote.path().join("proj");
        assert_eq!(std::fs::read(r.join("ok.txt")).unwrap(), b"ok");
        assert!(!r.join("link.txt").exists());
        assert!(!r.join("linkdir").exists());
        assert!(summary
            .skipped
            .iter()
            .all(|e| e.reason == SkipReason::Symlink));
        assert_eq!(summary.skipped.len(), 2);
    }

    /// The check the upload repeats right before each read refuses a file
    /// that turned into a link to something outside after the walk.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_grant_snapshot_refuses_a_file_swapped_for_an_outside_link() {
        use std::os::unix::fs::symlink;
        let s = setup_fs().await;
        let local = tempfile::tempdir().unwrap();
        let folder = local.path().join("proj");
        let outside = local.path().join("outside.txt");
        write(&folder.join("a.txt"), b"a");
        write(&outside, b"CANARY");
        s.grant_folder(&folder);
        let snap = s.grants.snapshot(s.session_id, None);
        let swapped = folder.join("a.txt");
        std::fs::remove_file(&swapped).unwrap();
        symlink(&outside, &swapped).unwrap();

        assert!(snap.check(&swapped).is_err());
    }

    #[tokio::test]
    async fn test_existing_file_is_listed_and_not_overwritten_without_confirmation() {
        let s = setup_fs().await;
        let local = tempfile::tempdir().unwrap();
        let folder = local.path().join("proj");
        write(&folder.join("a.txt"), b"new-a");
        write(&folder.join("b.txt"), b"new-b");
        s.grant_folder(&folder);
        let remote = tempfile::tempdir().unwrap();
        write(&remote.path().join("proj/a.txt"), b"old-a");
        write(&remote.path().join("proj/other.txt"), b"keep");

        let preview = s.folder_preview(&folder, remote.path()).await.unwrap();
        // The upload joins remote paths with "/", whatever the host OS.
        let a = format!("{}/proj/a.txt", remote_str(remote.path()));
        let shown: Vec<_> = preview.overwrites.iter().map(|o| o.path.clone()).collect();
        assert_eq!(shown, vec![a.clone()]);
        assert_eq!(preview.file_count, 2);

        // Not confirmed: left untouched and reported.
        let summary = s.folder_upload(&folder, remote.path(), &[]).await.unwrap();
        assert_eq!(
            std::fs::read(remote.path().join("proj/a.txt")).unwrap(),
            b"old-a"
        );
        assert_eq!(
            std::fs::read(remote.path().join("proj/b.txt")).unwrap(),
            b"new-b"
        );
        assert_eq!(
            std::fs::read(remote.path().join("proj/other.txt")).unwrap(),
            b"keep"
        );
        assert_eq!(summary.files_uploaded, 1);
        assert_eq!(summary.skipped.len(), 1);
        assert_eq!(summary.skipped[0].reason, SkipReason::OverwriteNotConfirmed);

        // Confirmed: overwritten.
        let summary = s.folder_upload(&folder, remote.path(), &[a]).await.unwrap();
        assert_eq!(
            std::fs::read(remote.path().join("proj/a.txt")).unwrap(),
            b"new-a"
        );
        // b.txt exists from the first run and was not confirmed: skipped.
        assert_eq!(summary.files_uploaded, 1);
        assert_eq!(summary.skipped.len(), 1);
    }

    /// One failing file does not stop the others, and the summary names it.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_one_failure_is_reported_and_the_rest_is_uploaded() {
        use std::os::unix::fs::PermissionsExt;
        let s = setup_fs().await;
        let local = tempfile::tempdir().unwrap();
        let folder = local.path().join("proj");
        write(&folder.join("a.txt"), b"a");
        write(&folder.join("locked.txt"), b"x");
        write(&folder.join("z.txt"), b"z");
        std::fs::set_permissions(
            folder.join("locked.txt"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        if std::fs::read(folder.join("locked.txt")).is_ok() {
            return; // running as root: the file stays readable
        }
        s.grant_folder(&folder);
        let remote = tempfile::tempdir().unwrap();

        let summary = s.folder_upload(&folder, remote.path(), &[]).await.unwrap();

        std::fs::set_permissions(
            folder.join("locked.txt"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert_eq!(summary.files_uploaded, 2);
        assert_eq!(summary.failed.len(), 1);
        assert_eq!(summary.failed[0].path, "locked.txt");
        assert!(remote.path().join("proj/z.txt").exists());
    }

    #[tokio::test]
    async fn test_target_that_is_a_file_aborts_without_writing() {
        let s = setup_fs().await;
        let local = tempfile::tempdir().unwrap();
        let folder = local.path().join("proj");
        write(&folder.join("a.txt"), b"a");
        s.grant_folder(&folder);
        let remote = tempfile::tempdir().unwrap();
        write(&remote.path().join("proj"), b"i am a file");

        assert!(s.folder_upload(&folder, remote.path(), &[]).await.is_err());
        assert_eq!(
            std::fs::read(remote.path().join("proj")).unwrap(),
            b"i am a file"
        );
    }

    #[tokio::test]
    async fn test_dropped_paths_are_classified_as_folder_or_file() {
        let s = setup_fs().await;
        let local = tempfile::tempdir().unwrap();
        let folder = local.path().join("proj");
        let file = local.path().join("f.txt");
        write(&folder.join("a.txt"), b"a");
        write(&file, b"f");
        s.drop_and_claim(vec![folder.clone(), file.clone()]);
        let ungranted = local.path().join("other");
        std::fs::create_dir_all(&ungranted).unwrap();

        let kinds = local_paths_are_folders(
            &s.sessions,
            &s.grants,
            s.edit_root(),
            s.session_id,
            &[
                folder.to_str().unwrap().into(),
                file.to_str().unwrap().into(),
                ungranted.to_str().unwrap().into(),
            ],
        );

        assert_eq!(kinds, vec![true, false, false]);
    }
}

/// Issue #571: a paste that the user cancels grants nothing — a following
/// upload of the clipboard file fails with `LOCAL_PATH_NOT_GRANTED`.
#[tokio::test]
async fn test_cancelled_clipboard_paste_grants_nothing() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    write(&file, b"x");

    let claimed = claim_clipboard_files_impl(
        &s.sessions,
        &s.grants,
        s.session_id,
        vec![file.clone()],
        |_| async { false },
    )
    .await
    .unwrap();
    assert_eq!(claimed, Some(Vec::new()));

    let err = s.upload(&file, "/srv/a.txt").await.unwrap_err();
    assert_eq!(err.message, LOCAL_PATH_NOT_GRANTED);
    assert_eq!(s.transfer_events(), 0);
}

/// Issue #571: after the confirmation the paths are granted and uploadable.
/// The dialog gets the clipboard files.
#[tokio::test]
async fn test_confirmed_clipboard_paste_grants_and_uploads() {
    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    write(&file, b"hello");

    let shown = std::sync::Mutex::new(Vec::new());
    let claimed = claim_clipboard_files_impl(
        &s.sessions,
        &s.grants,
        s.session_id,
        vec![file.clone()],
        |files| {
            *shown.lock().unwrap() = files;
            async { true }
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(*shown.lock().unwrap(), vec![file.clone()]);
    assert_eq!(claimed.len(), 1);

    s.upload(&file, "/srv/a.txt").await.unwrap();
    // A sibling that was not on the clipboard stays ungranted.
    let other = dir.path().join("b.txt");
    write(&other, b"y");
    assert_eq!(
        s.upload(&other, "/srv/b.txt").await.unwrap_err().message,
        LOCAL_PATH_NOT_GRANTED
    );
}

/// Issue #571: an empty clipboard shows no dialog and grants nothing; an
/// unknown session is an error and the dialog is never shown.
#[tokio::test]
async fn test_clipboard_paste_without_files_or_session_shows_no_dialog() {
    let s = setup().await;
    let asked = std::sync::atomic::AtomicBool::new(false);
    let ask = |_: Vec<std::path::PathBuf>| {
        asked.store(true, std::sync::atomic::Ordering::SeqCst);
        async { true }
    };
    let none = claim_clipboard_files_impl(&s.sessions, &s.grants, s.session_id, vec![], ask)
        .await
        .unwrap();
    assert_eq!(none, None);
    assert!(!asked.load(std::sync::atomic::Ordering::SeqCst));

    let file = std::path::PathBuf::from("/tmp/a.txt");
    let unknown = SessionId::new_v4();
    let err =
        claim_clipboard_files_impl(&s.sessions, &s.grants, unknown, vec![file.clone()], ask).await;
    assert!(err.is_err());
    assert!(!asked.load(std::sync::atomic::Ordering::SeqCst));
    assert!(s.grants.check(unknown, &file, None).is_err());
}

#[test]
fn test_paste_dialog_lists_files_and_target() {
    let texts = ClipboardPasteDialogTexts {
        title: "t".into(),
        intro: "Upload?".into(),
        target_label: "Target".into(),
        more_label: "and {count} more".into(),
        confirm_label: "Upload".into(),
        cancel_label: "Cancel".into(),
    };
    let files: Vec<std::path::PathBuf> = (0..14).map(|i| format!("/x/f{i}").into()).collect();
    let m = paste_dialog_message(&texts, &files, "/srv/www");
    assert!(m.contains("/x/f0") && m.contains("/x/f11") && !m.contains("/x/f12"));
    assert!(m.contains("and 2 more") && m.contains("Target: /srv/www"));
}

#[test]
fn test_paste_confirmation_text_with_percent_goes_through_the_shared_dialog_request() {
    let texts = ClipboardPasteDialogTexts {
        title: "t".into(),
        intro: "Upload?".into(),
        target_label: "Target".into(),
        more_label: "and {count} more".into(),
        confirm_label: "Upload".into(),
        cancel_label: "Cancel".into(),
    };
    let files = vec![std::path::PathBuf::from("/x/100%.txt")];
    let request = paste_confirm_request(&texts, &files, "/srv/50%/www");
    assert_eq!(request.ok_label, "Upload");
    assert_eq!(request.cancel_label, "Cancel");
    // The paste dialog keeps the library default icon it always had.
    assert_eq!(request.kind, crate::native_dialog::ConfirmKind::Info);
    assert!(request.message.contains("100%.txt") && request.message.contains("/srv/50%/www"));
    // The shared function's dialog text is built from this request.
    let shown = crate::native_dialog::dialog_parts(&request).description;
    #[cfg(target_os = "linux")]
    assert!(shown.contains("100%%.txt") && shown.contains("/srv/50%%/www"));
    #[cfg(not(target_os = "linux"))]
    assert_eq!(shown, request.message);
}

// Issue #679: the in-app editor (Android) reads and writes only a file inside
// this session's own edit-copy directory.

#[tokio::test]
async fn in_app_edit_copy_round_trips_inside_the_edit_dir() {
    let s = setup().await;
    let dir = s.edit_dir(s.session_id);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.conf");
    std::fs::write(&file, "old").unwrap();
    let p = file.to_str().unwrap();
    assert_eq!(
        read_edit_copy_text_impl(&s.sessions, s.edit_root(), s.session_id, p, 100).unwrap(),
        "old"
    );
    write_edit_copy_text_impl(&s.sessions, s.edit_root(), s.session_id, p, "new", 100).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
}

#[tokio::test]
async fn in_app_edit_copy_refuses_other_paths_and_sizes() {
    let s = setup().await;
    let dir = s.edit_dir(s.session_id);
    std::fs::create_dir_all(&dir).unwrap();
    let inside = dir.join("a.conf");
    std::fs::write(&inside, "0123456789").unwrap();
    // A file elsewhere, even one the session was granted, is refused.
    let outside_dir = tempfile::tempdir().unwrap();
    let outside = outside_dir.path().join("b.txt");
    std::fs::write(&outside, "x").unwrap();
    s.grants.grant(s.session_id, vec![outside.clone()]);
    let o = outside.to_str().unwrap();
    assert!(read_edit_copy_text_impl(&s.sessions, s.edit_root(), s.session_id, o, 100).is_err());
    assert!(
        write_edit_copy_text_impl(&s.sessions, s.edit_root(), s.session_id, o, "y", 100).is_err()
    );
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "x");
    // `..` out of the edit dir, and another session's directory.
    let escape = format!("{}/../../b", dir.display());
    assert!(
        read_edit_copy_text_impl(&s.sessions, s.edit_root(), s.session_id, &escape, 100).is_err()
    );
    let other = s.edit_dir(SessionId::new_v4());
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("c"), "z").unwrap();
    assert!(read_edit_copy_text_impl(
        &s.sessions,
        s.edit_root(),
        s.session_id,
        other.join("c").to_str().unwrap(),
        100
    )
    .is_err());
    // Size limits, both directions.
    let i = inside.to_str().unwrap();
    assert!(read_edit_copy_text_impl(&s.sessions, s.edit_root(), s.session_id, i, 5).is_err());
    assert!(write_edit_copy_text_impl(
        &s.sessions,
        s.edit_root(),
        s.session_id,
        i,
        "0123456789",
        5
    )
    .is_err());
    assert_eq!(std::fs::read_to_string(&inside).unwrap(), "0123456789");
}

// Spec 0054, part 4: `open_edit_copy` opens only this session's edit copy,
// derives the type again from the name on disk and takes the program from
// the settings, never from the webview.

/// A program the check accepts on this system: an application bundle on
/// macOS, an `.exe` on Windows, an executable file elsewhere.
fn fake_editor_program(dir: &std::path::Path) -> String {
    let editor = if cfg!(target_os = "macos") {
        let bundle = dir.join("editor.app");
        std::fs::create_dir(&bundle).unwrap();
        bundle
    } else {
        let file = dir.join(if cfg!(windows) {
            "editor.exe"
        } else {
            "editor"
        });
        std::fs::write(&file, b"MZ\x90\x00").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        file
    };
    editor.to_string_lossy().into_owned()
}

#[tokio::test]
async fn open_edit_copy_refuses_a_program_in_a_refused_folder_such_as_the_downloads() {
    let s = setup().await;
    let dir = s.edit_dir(s.session_id);
    std::fs::create_dir_all(&dir).unwrap();
    let conf = dir.join("nginx.conf");
    std::fs::write(&conf, "x").unwrap();
    let downloads = tempfile::tempdir().unwrap();
    let editor = fake_editor_program(downloads.path());
    let open = |dirs: &[std::path::PathBuf]| {
        edit_copy_to_open(
            &s.sessions,
            s.edit_root(),
            s.session_id,
            conf.to_str().unwrap(),
            &serde_json::json!({ ".conf": editor }),
            dirs,
        )
    };
    assert!(open(&[]).is_ok());
    let err = open(&[downloads.path().to_path_buf()]).unwrap_err();
    assert_eq!(err.code, Some("EDIT_COPY_PROGRAM_REFUSED"));
}

#[tokio::test]
async fn open_edit_copy_refuses_program_types_without_a_set_program() {
    let s = setup().await;
    let dir = s.edit_dir(s.session_id);
    std::fs::create_dir_all(&dir).unwrap();
    let conf = dir.join("nginx.conf");
    std::fs::write(&conf, "x").unwrap();
    let program = dir.join("run.jar");
    std::fs::write(&program, "x").unwrap();
    let editor_dir = tempfile::tempdir().unwrap();
    let editor = fake_editor_program(editor_dir.path());
    let open = |path: &std::path::Path, apps: serde_json::Value| {
        edit_copy_to_open(
            &s.sessions,
            s.edit_root(),
            s.session_id,
            path.to_str().unwrap(),
            &apps,
            &[],
        )
    };
    let none = serde_json::json!({});
    assert_eq!(
        open(&conf, none.clone()).unwrap(),
        (conf.canonicalize().unwrap(), None)
    );
    // The opener is given the resolved path, not the setting as typed.
    let resolved = std::fs::canonicalize(&editor).unwrap();
    assert_eq!(
        open(&conf, serde_json::json!({".conf": editor}))
            .unwrap()
            .1
            .map(|p| p.trim_start_matches(r"\\?\").to_string()),
        Some(
            resolved
                .to_string_lossy()
                .trim_start_matches(r"\\?\")
                .to_string()
        )
    );
    let err = open(&program, none.clone()).unwrap_err();
    assert_eq!(err.code, Some("EDIT_COPY_PROGRAM_TYPE"), "{err:?}");
    assert!(open(&program, serde_json::json!({".jar": "  "})).is_err());
    assert!(open(&program, serde_json::json!({".conf": editor})).is_err());
    assert!(open(&program, serde_json::json!({"JAR": editor})).is_ok());
    // A link inside the edit dir is judged by the file it leads to.
    #[cfg(unix)]
    {
        let link = dir.join("innocent.txt");
        std::os::unix::fs::symlink(&program, &link).unwrap();
        assert!(open(&link, none).is_err());
    }
}

// The content check applies on Linux and WSL only.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn open_edit_copy_judges_names_without_a_program_extension_by_content() {
    let s = setup().await;
    let dir = s.edit_dir(s.session_id);
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, bytes: &[u8]| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let open = |path: &std::path::Path, apps: serde_json::Value| {
        edit_copy_to_open(
            &s.sessions,
            s.edit_root(),
            s.session_id,
            path.to_str().unwrap(),
            &apps,
            &[],
        )
    };
    let none = serde_json::json!({});
    for (name, bytes) in [
        ("tool", &b"\x7fELF\x02\x01"[..]),
        ("setup", b"MZ\x90\x00"),
        ("pkg", b"\xed\xab\xee\xdb\x03"),
        ("launcher", b"[Desktop Entry]\nExec=x\n"),
        ("data.unknownext", b"\x7fELF\x02\x01"),
    ] {
        let err = open(&write(name, bytes), none.clone()).unwrap_err();
        assert_eq!(err.code, Some("EDIT_COPY_PROGRAM_TYPE"), "{name}");
    }
    for (name, bytes) in [
        ("README", &b"Read me\n"[..]),
        ("Makefile", b"all:\n\ttrue\n"),
        ("empty", b""),
    ] {
        assert!(open(&write(name, bytes), none.clone()).is_ok(), "{name}");
    }
    // An everyday extension does not skip the content check.
    for (name, bytes) in [
        ("table.csv", &b"MZ,1,2\n"[..]),
        ("notes.md", b"[Desktop Entry]\n"),
    ] {
        let err = open(&write(name, bytes), none.clone()).unwrap_err();
        assert_eq!(err.code, Some("EDIT_COPY_PROGRAM_TYPE"), "{name}");
    }
    for (name, bytes) in [
        ("plain.csv", &b"a,b\n1,2\n"[..]),
        ("setup.cfg", b"[DEFAULT]\nverbose = 1\n"),
    ] {
        assert!(open(&write(name, bytes), none.clone()).is_ok(), "{name}");
    }
    // A regular file whose content cannot be read is refused, not opened.
    {
        use std::os::unix::fs::PermissionsExt;
        let unreadable = write("unreadable", b"text");
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Mode 000 does not stop a superuser; nothing to prove there.
        if std::fs::File::open(&unreadable).is_err() {
            assert!(open(&unreadable, none.clone()).is_err());
        } else {
            eprintln!("skipped: the file stays readable for this user");
        }
    }
    // A program the user set for the type still opens the file.
    let editor_dir = tempfile::tempdir().unwrap();
    let editor = fake_editor_program(editor_dir.path());
    let elf = write("data.unknownext", b"\x7fELF\x02\x01");
    let (_, program) = open(&elf, serde_json::json!({ ".unknownext": editor })).unwrap();
    assert!(program.is_some());
    let csv = write("table.csv", b"MZ,1,2\n");
    let (_, program) = open(&csv, serde_json::json!({ ".csv": editor })).unwrap();
    assert!(program.is_some());
}

#[tokio::test]
async fn open_edit_copy_refuses_a_shell_or_interpreter_as_the_program() {
    let s = setup().await;
    let dir = s.edit_dir(s.session_id);
    std::fs::create_dir_all(&dir).unwrap();
    let conf = dir.join("nginx.conf");
    std::fs::write(&conf, "x").unwrap();
    // A program inside the app's own folders and one that cannot be found.
    let app_dir = tempfile::tempdir().unwrap();
    let planted = fake_editor_program(app_dir.path());
    let missing = app_dir
        .path()
        .join("missing")
        .to_string_lossy()
        .into_owned();
    for program in [
        "/bin/sh",
        "cmd.exe",
        "osascript",
        "C:\\Windows\\System32\\cmd.exe",
        "xdg-open",
        "no-such-editor-7c1f",
        planted.as_str(),
        missing.as_str(),
    ] {
        let err = edit_copy_to_open(
            &s.sessions,
            s.edit_root(),
            s.session_id,
            conf.to_str().unwrap(),
            &serde_json::json!({ ".conf": program }),
            &[app_dir.path().to_path_buf()],
        )
        .unwrap_err();
        assert_eq!(err.code, Some("EDIT_COPY_PROGRAM_REFUSED"), "{program}");
    }
}

#[tokio::test]
async fn open_edit_copy_refuses_paths_outside_the_edit_dir() {
    let s = setup().await;
    let outside_dir = tempfile::tempdir().unwrap();
    let outside = outside_dir.path().join("b.txt");
    std::fs::write(&outside, "x").unwrap();
    s.grants.grant(s.session_id, vec![outside.clone()]);
    assert!(edit_copy_to_open(
        &s.sessions,
        s.edit_root(),
        s.session_id,
        outside.to_str().unwrap(),
        &serde_json::json!({".txt": "/usr/bin/editor"}),
        &[],
    )
    .is_err());
}

#[test]
fn text_editor_fallback_is_fixed_per_system() {
    use app_logic::local_open::DesktopOs;
    let mac = text_editor_fallback(DesktopOs::MacOs).unwrap();
    assert_eq!(mac.program, std::path::PathBuf::from("/usr/bin/open"));
    assert_eq!(mac.args, ["-t", "--"]);
    let win = text_editor_fallback(DesktopOs::Windows).unwrap();
    assert!(
        win.program.ends_with("System32/notepad.exe")
            || win.program.ends_with(r"System32\notepad.exe")
    );
    assert!(win.program.is_absolute() || cfg!(not(windows)));
    assert_eq!(text_editor_fallback(DesktopOs::Linux), None);
    assert_eq!(text_editor_fallback(DesktopOs::Wsl), None);
}

#[test]
fn failed_default_application_falls_back_to_the_text_editor() {
    let mut ran = false;
    let result = open_or_fall_back(false, Err("raw".into()), Some(1), |_| {
        ran = true;
        Ok(())
    });
    assert!(result.is_ok() && ran);
    // A working default application never reaches the fallback.
    open_or_fall_back(false, Ok(()), Some(1), |_| panic!("no fallback")).unwrap();
}

#[test]
fn failed_fallback_or_no_fallback_is_no_program() {
    let err = open_or_fall_back(false, Err("raw launcher text".into()), Some(1), |_| {
        Err(std::io::Error::other("x"))
    })
    .unwrap_err();
    assert_eq!(err.code, Some("EDIT_COPY_NO_PROGRAM"));
    assert!(!err.message.contains("raw launcher text"));
    let err = open_or_fall_back(false, Err("raw".into()), None::<u8>, |_| Ok(())).unwrap_err();
    assert_eq!(err.code, Some("EDIT_COPY_NO_PROGRAM"));
}

#[test]
fn failed_set_program_never_falls_back() {
    let err =
        open_or_fall_back(true, Err("raw".into()), Some(1), |_| panic!("no fallback")).unwrap_err();
    assert_eq!(err.code, Some("OPEN_PATH_FAILED"));
}

#[test]
fn default_open_route_uses_a_launcher_only_on_linux() {
    use app_logic::local_open::DesktopOs;
    let any = |_: &str| true;
    assert_eq!(default_open_route(DesktopOs::Wsl, any), DefaultOpen::Plugin);
    {
        let os = DesktopOs::Linux;
        assert_eq!(
            default_open_route(os, any),
            DefaultOpen::Launcher("xdg-open", &[])
        );
        assert_eq!(
            default_open_route(os, |p| p == "gio"),
            DefaultOpen::Launcher("gio", &["open"])
        );
        // No launcher at all is not "no handler": the plugin decides.
        assert_eq!(default_open_route(os, |_| false), DefaultOpen::Plugin);
    }
    assert_eq!(
        default_open_route(DesktopOs::MacOs, any),
        DefaultOpen::Plugin
    );
    assert_eq!(
        default_open_route(DesktopOs::Windows, any),
        DefaultOpen::Plugin
    );
}

#[test]
fn set_program_goes_to_the_plugin_and_only_no_program_to_the_launcher() {
    use app_logic::local_open::DesktopOs;
    use std::cell::RefCell;
    let path = std::path::Path::new("/tmp/a.txt");
    let calls = RefCell::new(Vec::new());
    let run = |open_with: Option<&str>| {
        calls.borrow_mut().clear();
        open_with_program_or_default(
            DesktopOs::Linux,
            |_| true,
            path,
            open_with.map(String::from),
            |p, _, _| {
                calls.borrow_mut().push(format!("launcher:{p}"));
                Ok(())
            },
            |_, w| {
                calls.borrow_mut().push(format!("plugin:{w:?}"));
                Ok(())
            },
        )
        .unwrap();
        calls.borrow().clone()
    };
    assert_eq!(run(Some("/usr/bin/ed")), ["plugin:Some(\"/usr/bin/ed\")"]);
    assert_eq!(run(None), ["launcher:xdg-open"]);
    // WSL has no Linux launcher route: the plugin gets no program.
    let mut seen = Vec::new();
    open_with_program_or_default(
        DesktopOs::Wsl,
        |_| true,
        path,
        None,
        |_, _, _| panic!("WSL never uses a Linux launcher"),
        |_, w| {
            seen.push(w);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(seen, [None]);
}

#[test]
fn a_launcher_that_finds_no_handler_gives_no_program() {
    assert!(launcher_result(true, "exit status: 0").is_ok());
    let err = launcher_result(false, "exit status: 4").unwrap_err();
    let result = open_or_fall_back(false, Err(err), None::<u8>, |_| Ok(()));
    assert_eq!(result.unwrap_err().code, Some("EDIT_COPY_NO_PROGRAM"));
}

#[cfg(unix)]
#[test]
fn run_launcher_reads_an_early_exit_and_does_not_wait_for_a_long_running_one() {
    use std::time::{Duration, Instant};
    let p = std::path::Path::new("x");
    let window = Duration::from_secs(5);
    assert!(run_launcher("sh", &["-c", "exit 0", "--"], p, window).is_ok());
    assert!(run_launcher("sh", &["-c", "exit 4", "--"], p, window).is_err());
    assert!(run_launcher("/nonexistent/launcher", &[], p, window).is_err());
    let start = Instant::now();
    assert!(run_launcher(
        "sh",
        &["-c", "sleep 30", "--"],
        p,
        Duration::from_millis(200)
    )
    .is_ok());
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn open_edit_copy_with_refuses_a_program_type_before_any_opener_runs() {
    let s = setup().await;
    let dir = s.edit_dir(s.session_id);
    std::fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("run.jar");
    std::fs::write(&jar, "x").unwrap();
    let err = open_edit_copy_with(
        &s.sessions,
        s.edit_root(),
        s.session_id,
        jar.to_str().unwrap(),
        &serde_json::json!({}),
        &[],
        |_, _| panic!("opener must not run"),
        Some(1),
        |_, _| panic!("fallback must not run"),
    )
    .unwrap_err();
    assert_eq!(err.code, Some("EDIT_COPY_PROGRAM_TYPE"));
}

#[tokio::test]
async fn open_edit_copy_with_falls_back_only_when_the_default_application_fails() {
    let s = setup().await;
    let dir = s.edit_dir(s.session_id);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(".env.local");
    std::fs::write(&file, "x").unwrap();
    let mut ran = false;
    open_edit_copy_with(
        &s.sessions,
        s.edit_root(),
        s.session_id,
        file.to_str().unwrap(),
        &serde_json::json!({}),
        &[],
        |_, program| {
            assert!(program.is_none());
            Err("no handler".into())
        },
        Some(1),
        |_, path| {
            assert_eq!(path.canonicalize().unwrap(), file.canonicalize().unwrap());
            ran = true;
            Ok(())
        },
    )
    .unwrap();
    assert!(ran);
}
