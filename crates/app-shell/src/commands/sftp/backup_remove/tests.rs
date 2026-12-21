//! Issue #1953: the extension API that removes a recorded backup.
//!
//! The flow under test is [`remove_file_backup_in`], the same function the
//! public `remove_file_backup` calls; only the lookup of the Tauri state is
//! missing. SFTP runs through the real browser-channel frame
//! (`run_browser_command_in` → `with_browser_channel`).

use std::sync::Arc;

use async_trait::async_trait;
use ssh_manager_core::profiles::ProfileStore;
use ssh_manager_core::ssh::mock::{lstat_entry, MockSftpSession};
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, PtySize, SshError, SshTransport};

use super::*;
use crate::elevated_sftp::ElevatedSftp;
use crate::test_support::log_capture::capture_logs;
use app_logic::events::TestEmitter;

const BACKUP: &str = "/home/deploy/app.conf.smartssh-backup-20260101-000000";
const ORIGINAL: &str = "/home/deploy/app.conf";

struct NoTransport;
#[async_trait]
impl SshTransport for NoTransport {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        Err(SshError::ChannelError("no exec in these tests".into()))
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

struct Setup {
    sessions: SessionManager,
    registry: ElevatedSftpRegistry,
    session_id: SessionId,
    profiles: persistence_sqlite::SqliteProfileStore,
    store: persistence_sqlite::SqliteChatSessionStore,
    server_id: ssh_manager_core::shared::ServerId,
    chat_id: Uuid,
    entry_id: Uuid,
    emitter: TestEmitter,
    _tmp: tempfile::TempDir,
}

async fn create_server(
    profile_store: &persistence_sqlite::SqliteProfileStore,
    server_id: ssh_manager_core::shared::ServerId,
) {
    let now = chrono::Utc::now();
    profile_store
        .create_server(&ssh_manager_core::profiles::Server {
            id: server_id,
            name: "Test".to_string(),
            host: "example.invalid".to_string(),
            port: 22,
            username: "deploy".to_string(),
            group_id: None,
            tags: Vec::new(),
            auth: ssh_manager_core::profiles::AuthMethod::Agent,
            notes: String::new(),
            jump_host: None,
            post_ingest_policy: ssh_manager_core::profiles::PostIngestPolicy::default(),
            ai_injection_check_enabled: false,
            sftp_server_path: None,
            elevation_allowed: true,
            file_transfer_only: false,
            start_directory: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
}

/// A session with a saved chat that remembers one backup at [`BACKUP`], whose
/// normal SFTP channel is `normal`.
async fn setup(normal: &MockSftpSession) -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let profile_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&tmp.path().join("t.sqlite3"))
            .await
            .unwrap();
    let server_id = ssh_manager_core::shared::ServerId::new();
    create_server(&profile_store, server_id).await;
    let store = profile_store.chat_session_store();
    let chat_id = store.create_session(&server_id, None).await.unwrap();
    let entry_id = store
        .add_file_backup(chat_id, ORIGINAL, BACKUP, false)
        .await
        .unwrap()
        .unwrap()
        .id;

    let mut session = app_logic::test_support::session_with_transport_and_server_id(
        Box::new(NoTransport),
        server_id,
    );
    session.set_chat_session_store_for_tests(Some(store.clone()));
    session.set_chat_session_id_for_tests(tokio::sync::Mutex::new(Some(chat_id)));
    session.set_sftp_for_tests(Box::new(normal.clone())).await;
    let sessions = SessionManager::new();
    let session_id = SessionId::new_v4();
    sessions.insert(session_id, Arc::new(session));
    Setup {
        sessions,
        registry: ElevatedSftpRegistry::default(),
        session_id,
        profiles: profile_store,
        store,
        server_id,
        chat_id,
        entry_id,
        emitter: TestEmitter::default(),
        _tmp: tmp,
    }
}

impl Setup {
    async fn remove(&self, entry_id: Uuid, elevated: bool) -> CommandResult<RemoveBackupOutcome> {
        remove_file_backup_in(
            &self.sessions,
            &self.registry,
            &self.emitter,
            self.session_id,
            entry_id,
            elevated,
        )
        .await
    }

    async fn entries(&self) -> usize {
        self.store.count_file_backups(self.chat_id).await.unwrap()
    }

    fn events(&self) -> Vec<(String, serde_json::Value)> {
        self.emitter.events.lock().unwrap().clone()
    }
}

fn removes(sftp: &MockSftpSession) -> Vec<String> {
    sftp.calls()
        .into_iter()
        .filter(|c| c.starts_with("remove"))
        .collect()
}

#[tokio::test]
async fn test_regular_file_is_removed_entry_dropped_event_without_path() {
    let sftp = MockSftpSession::new().with_file(BACKUP, b"alt".to_vec());
    let s = setup(&sftp).await;

    let outcome = s.remove(s.entry_id, false).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::Removed);
    assert!(sftp.calls().contains(&format!("lstat {BACKUP}")));
    assert_eq!(removes(&sftp), vec![format!("remove {BACKUP}")]);
    assert_eq!(s.entries().await, 0);
    let events = s.events();
    let changed: Vec<_> = events
        .iter()
        .filter(|(n, _)| n == "chat-backups-changed")
        .collect();
    assert_eq!(changed.len(), 1, "{events:?}");
    assert_eq!(changed[0].1["count"], 0);
    assert_eq!(changed[0].1["chatSessionId"], s.chat_id.to_string());
    assert!(
        !changed[0].1.to_string().contains("smartssh-backup"),
        "no path in the event"
    );
}

#[tokio::test]
async fn test_missing_file_is_already_gone_and_entry_dropped() {
    let sftp = MockSftpSession::new().with_file(ORIGINAL, b"neu".to_vec());
    let s = setup(&sftp).await;

    let outcome = s.remove(s.entry_id, false).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::AlreadyGone);
    assert!(removes(&sftp).is_empty(), "{:?}", sftp.calls());
    assert_eq!(s.entries().await, 0);
}

/// Only the typed "no such file" means gone: any other failed `lstat` (what
/// OpenSSH answers to an I/O error is a plain failure) keeps the entry, even
/// when the parent folder does not list the name.
#[tokio::test]
async fn test_failed_lstat_that_is_not_no_such_file_keeps_the_entry() {
    let sftp = MockSftpSession::new()
        .with_lstat_rule(|path| Some(Err(SshError::ChannelError(format!("broken: {path}")))));
    let s = setup(&sftp).await;

    let err = s.remove(s.entry_id, false).await.unwrap_err();

    assert!(err.message.contains("broken"), "{err:?}");
    assert!(removes(&sftp).is_empty());
    assert_eq!(s.entries().await, 1);
}

/// A missing parent folder is "no such file" as well: the backup is gone.
#[tokio::test]
async fn test_missing_parent_folder_is_already_gone() {
    let sftp = MockSftpSession::new()
        .with_lstat_rule(|path| Some(Err(SshError::SftpNoSuchFile(format!("{path}: no parent")))));
    let s = setup(&sftp).await;

    let outcome = s.remove(s.entry_id, false).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::AlreadyGone);
    assert_eq!(s.entries().await, 0);
}

/// The file vanishes between the `lstat` and the `REMOVE`.
#[tokio::test]
async fn test_file_gone_before_the_remove_is_already_gone() {
    let sftp = MockSftpSession::new()
        .with_lstat_rule(|p| (p == BACKUP).then(|| Ok(lstat_entry(p, false, false))));
    let s = setup(&sftp).await;

    let outcome = s.remove(s.entry_id, false).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::AlreadyGone);
    assert_eq!(s.entries().await, 0);
}

/// A session whose current chat belongs to another server cannot act on that
/// chat's entries.
#[tokio::test]
async fn test_entry_of_a_chat_of_another_server_fails_without_touching_the_server() {
    let sftp = MockSftpSession::new().with_file("/x/foreign-backup", b"alt".to_vec());
    let s = setup(&sftp).await;
    let other_server = ssh_manager_core::shared::ServerId::new();
    create_server(&s.profiles, other_server).await;
    let foreign_chat = s.store.create_session(&other_server, None).await.unwrap();
    let foreign = s
        .store
        .add_file_backup(foreign_chat, ORIGINAL, "/x/foreign-backup", false)
        .await
        .unwrap()
        .unwrap()
        .id;
    let session = app_logic::session::require_session(&s.sessions, s.session_id).unwrap();
    *session.persistence.chat_session_id.lock().await = Some(foreign_chat);

    let err = s.remove(foreign, false).await.unwrap_err();

    assert_eq!(err.code, Some(CHAT_BACKUP_NOT_FOUND));
    assert!(sftp.calls().is_empty(), "{:?}", sftp.calls());
    assert_eq!(s.store.count_file_backups(foreign_chat).await.unwrap(), 1);
}

#[tokio::test]
async fn test_symlink_is_not_removed_and_entry_dropped() {
    let sftp = MockSftpSession::new()
        .with_file("/etc/passwd", b"x".to_vec())
        .with_lstat_rule(|p| (p == BACKUP).then(|| Ok(lstat_entry(p, false, true))));
    let s = setup(&sftp).await;

    let outcome = s.remove(s.entry_id, false).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::NotARegularFile);
    assert!(removes(&sftp).is_empty(), "{:?}", sftp.calls());
    assert_eq!(s.entries().await, 0);
}

#[tokio::test]
async fn test_directory_is_not_removed_and_entry_dropped() {
    let sftp = MockSftpSession::new()
        .with_file(format!("{BACKUP}/inner"), b"x".to_vec())
        .with_dir(BACKUP);
    let s = setup(&sftp).await;

    let outcome = s.remove(s.entry_id, false).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::NotARegularFile);
    assert!(removes(&sftp).is_empty(), "{:?}", sftp.calls());
    assert!(!sftp.calls().iter().any(|c| c.starts_with("remove_dir")));
    assert_eq!(s.entries().await, 0);
}

#[tokio::test]
async fn test_permission_denied_on_remove_keeps_entry() {
    let sftp = MockSftpSession::new()
        .with_file(BACKUP, b"alt".to_vec())
        .with_permission_denied(BACKUP);
    let s = setup(&sftp).await;

    let outcome = s.remove(s.entry_id, false).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::PermissionDenied);
    assert_eq!(s.entries().await, 1);
    assert!(s.events().iter().all(|(n, _)| n != "chat-backups-changed"));
}

#[tokio::test]
async fn test_permission_denied_on_lstat_keeps_entry() {
    let sftp = MockSftpSession::new()
        .with_lstat_rule(|_| Some(Err(SshError::SftpPermissionDenied("lstat denied".into()))));
    let s = setup(&sftp).await;

    let outcome = s.remove(s.entry_id, false).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::PermissionDenied);
    assert!(removes(&sftp).is_empty());
    assert_eq!(s.entries().await, 1);
}

#[tokio::test]
async fn test_elevated_without_channel_touches_nothing() {
    let sftp = MockSftpSession::new().with_file(BACKUP, b"alt".to_vec());
    let s = setup(&sftp).await;

    let outcome = s.remove(s.entry_id, true).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::ElevationNotActive);
    assert!(sftp.calls().is_empty(), "{:?}", sftp.calls());
    assert_eq!(s.entries().await, 1);
}

#[tokio::test]
async fn test_elevated_with_channel_removes_over_it_and_audits() {
    let normal = MockSftpSession::new().with_file(BACKUP, b"alt".to_vec());
    let elevated = MockSftpSession::new().with_file(BACKUP, b"alt".to_vec());
    let s = setup(&normal).await;
    s.registry.insert_for_tests(
        s.session_id,
        ElevatedSftp::new("root".to_string(), Box::new(elevated.clone())),
    );
    let (logs, _capture) = capture_logs();

    let outcome = s.remove(s.entry_id, true).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::Removed);
    assert_eq!(removes(&elevated), vec![format!("remove {BACKUP}")]);
    assert!(normal.calls().is_empty(), "{:?}", normal.calls());
    let audit = logs.audit_lines("delete", BACKUP);
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(
        audit[0].get("target_user").map(String::as_str),
        Some("root")
    );
    assert_eq!(audit[0].get("ok").map(String::as_str), Some("true"));
    assert_eq!(s.entries().await, 0);
}

#[tokio::test]
async fn test_revoked_elevated_channel_counts_as_not_active() {
    let normal = MockSftpSession::new();
    let elevated = MockSftpSession::new().with_file(BACKUP, b"alt".to_vec());
    let s = setup(&normal).await;
    s.registry.insert_for_tests(
        s.session_id,
        ElevatedSftp::new("root".to_string(), Box::new(elevated.clone())),
    );
    assert!(s.registry.revoke_session(s.session_id));

    let outcome = s.remove(s.entry_id, true).await.unwrap();

    assert_eq!(outcome, RemoveBackupOutcome::ElevationNotActive);
    assert!(elevated.calls().is_empty());
    assert_eq!(s.entries().await, 1);
}

#[tokio::test]
async fn test_unknown_entry_or_entry_of_another_chat_fails_without_touching_the_server() {
    let sftp = MockSftpSession::new().with_file(BACKUP, b"alt".to_vec());
    let s = setup(&sftp).await;
    // An entry of another chat of the same server.
    let other_chat = s.store.create_session(&s.server_id, None).await.unwrap();
    let foreign = s
        .store
        .add_file_backup(other_chat, ORIGINAL, "/x/other-backup", false)
        .await
        .unwrap()
        .unwrap()
        .id;

    for id in [Uuid::new_v4(), foreign] {
        let err = s.remove(id, false).await.unwrap_err();
        assert_eq!(err.code, Some(CHAT_BACKUP_NOT_FOUND));
    }
    assert!(sftp.calls().is_empty(), "{:?}", sftp.calls());
    assert_eq!(s.entries().await, 1);
}
