//! Issue #1953: an AI file write that created a server-side backup records it
//! for the session's saved chat (Spec 0020, §4.2 item 4 and §7).

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::FilterEngine;
use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::events::TestEmitter;
use crate::orchestration::run_chat_turn;
use crate::test_support::log_capture;

use super::super::test_support::*;
use super::*;

const FILE: &str = "/home/deploy/app.conf";

/// One confirmed write of `FILE` in a session with a real saved chat. Returns
/// the chat store, the chat id and the events the turn emitted.
async fn write_in_saved_chat(
    mock_sftp: MockSftpSession,
    transport: MockSshTransport,
    sudo_password: bool,
) -> (
    persistence_sqlite::SqliteChatSessionStore,
    Uuid,
    Vec<(String, serde_json::Value)>,
    tempfile::TempDir,
) {
    let (mut session, chat_store, chat_id, tmp) = session_with_real_chat_persistence(
        vec![
            AiEvent::ActionProposed(AiAction::WriteRemoteFile {
                path: FILE.to_string(),
                content: "neuer inhalt".to_string(),
            }),
            AiEvent::Done,
        ],
        transport,
    )
    .await;
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));
    if sudo_password {
        session
            .set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    }
    session.set_sftp_for_tests(Box::new(mock_sftp)).await;
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let turn = run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    );
    let responder = approve_first_proposed_action(&emitter, &confirmations);
    tokio::join!(turn, responder);
    let events = emitter.events.lock().unwrap().clone();
    (chat_store, chat_id, events, tmp)
}

/// Regular SFTP overwrite: one entry with both paths and `via_sudo = false`;
/// the event carries ids and the count, no path.
#[tokio::test]
async fn test_overwrite_records_one_entry_and_announces_it_without_paths() {
    let sftp = MockSftpSession::new().with_file(FILE, b"alt".to_vec());
    let (store, chat_id, events, _tmp) =
        write_in_saved_chat(sftp, MockSshTransport::default(), false).await;

    let entries = store.list_file_backups(chat_id).await.unwrap();
    assert_eq!(entries.len(), 1, "{events:?}");
    assert_eq!(entries[0].original_path, FILE);
    assert!(entries[0]
        .backup_path
        .starts_with("/home/deploy/app.conf.smartssh-backup-"));
    assert!(!entries[0].via_sudo);

    let changed: Vec<_> = events
        .iter()
        .filter(|(name, _)| name == "chat-backups-changed")
        .collect();
    assert_eq!(changed.len(), 1);
    let payload = &changed[0].1;
    assert_eq!(payload["count"], serde_json::json!(1));
    assert_eq!(payload["chatSessionId"], chat_id.to_string());
    assert!(!payload.to_string().contains("smartssh-backup"));
    assert!(!payload.to_string().contains("app.conf"));
}

/// A new file has no backup, so nothing is recorded and no event is sent.
#[tokio::test]
async fn test_new_file_records_nothing() {
    let (store, chat_id, events, _tmp) =
        write_in_saved_chat(MockSftpSession::new(), MockSshTransport::default(), false).await;
    assert!(events.iter().any(|(n, _)| n == "chat-action-result"));
    assert!(store.list_file_backups(chat_id).await.unwrap().is_empty());
    assert!(events.iter().all(|(n, _)| n != "chat-backups-changed"));
}

/// A write that fails records nothing (here: the backup copy cannot be made
/// because the file is unreadable and no sudo password is configured).
#[tokio::test]
async fn test_failed_write_records_nothing() {
    let sftp = MockSftpSession::new()
        .with_file(FILE, b"alt".to_vec())
        .with_permission_denied(FILE);
    let (store, chat_id, events, _tmp) =
        write_in_saved_chat(sftp, MockSshTransport::default(), false).await;
    assert!(
        events.iter().all(|(n, _)| n != "chat-backups-changed"),
        "{events:?}"
    );
    assert!(store.list_file_backups(chat_id).await.unwrap().is_empty());
}

/// Sudo fallback: one entry with `via_sudo = true`.
#[tokio::test]
async fn test_sudo_fallback_records_an_entry_marked_as_sudo() {
    let transport = MockSshTransport::default()
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''ulimit -f ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''b=$3; ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''[ -e ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S rm -f -- ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S install -m 644 ",
            output(""),
        );
    let sftp = MockSftpSession::new()
        .with_file(FILE, b"alt".to_vec())
        .with_permission_denied(FILE)
        .with_lstat_prefix("/home/deploy/app.conf.smartssh-backup-", false, false);
    let (store, chat_id, _events, _tmp) = write_in_saved_chat(sftp, transport, true).await;
    let entries = store.list_file_backups(chat_id).await.unwrap();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].via_sudo);
    assert_eq!(entries[0].original_path, FILE);
}

/// A failing store neither fails the write nor puts a path into a log line at
/// info or above (Spec 0094).
#[tokio::test]
async fn test_failing_store_does_not_fail_the_write_and_logs_no_path() {
    log_capture::start_recording();
    let (session, chat_store, _chat_id, _tmp) =
        session_with_real_chat_persistence(Vec::new(), MockSshTransport::default()).await;
    chat_store.close_for_tests().await;
    let emitter = TestEmitter::default();
    crate::chat_file_backups::record_file_backup(
        &session,
        &emitter,
        Uuid::new_v4(),
        true,
        (FILE, "/home/deploy/app.conf.smartssh-backup-1"),
        false,
    )
    .await;
    let lines = log_capture::recorded_text();
    assert!(
        lines.contains("checking the server of the chat failed"),
        "{lines}"
    );
    assert!(!lines.contains("app.conf"), "{lines}");
    assert!(emitter.events.lock().unwrap().is_empty());
}

/// MCP actions (`persist = false`), sessions without a saved chat and paths
/// the redactor changes record nothing.
#[tokio::test]
async fn test_scope_and_redaction_skip_recording() {
    let backup = "/home/deploy/app.conf.smartssh-backup-1";
    let (session, store, chat_id, _tmp) =
        session_with_real_chat_persistence(Vec::new(), MockSshTransport::default()).await;
    let emitter = TestEmitter::default();
    let id = Uuid::new_v4();

    crate::chat_file_backups::record_file_backup(
        &session,
        &emitter,
        id,
        false,
        (FILE, backup),
        false,
    )
    .await;

    let secret_path = "/srv/app/api_key=sk-abcdefghijklmnopqrstuvwxyz0123456789.conf";
    assert_ne!(
        session.redactor.redact_text(secret_path),
        secret_path,
        "the test needs a path the redactor changes"
    );
    crate::chat_file_backups::record_file_backup(
        &session,
        &emitter,
        id,
        true,
        (secret_path, backup),
        false,
    )
    .await;
    crate::chat_file_backups::record_file_backup(
        &session,
        &emitter,
        id,
        true,
        (FILE, secret_path),
        false,
    )
    .await;
    assert!(store.list_file_backups(chat_id).await.unwrap().is_empty());

    let without_chat = test_session(Vec::new(), MockSshTransport::default());
    crate::chat_file_backups::record_file_backup(
        &without_chat,
        &emitter,
        id,
        true,
        (FILE, backup),
        false,
    )
    .await;
    assert!(emitter.events.lock().unwrap().is_empty());
}

/// A session whose current chat belongs to another server neither records
/// into that chat nor reads its entries for the prompt.
#[tokio::test]
async fn test_chat_of_another_server_is_neither_recorded_into_nor_listed() {
    let (mut session, store, chat_id, _tmp) =
        session_with_real_chat_persistence(Vec::new(), MockSshTransport::default()).await;
    let backup = "/home/deploy/app.conf.smartssh-backup-1";
    store
        .add_file_backup(chat_id, FILE, backup, false)
        .await
        .unwrap();
    assert_eq!(
        crate::chat_file_backups::current_file_backups(&session)
            .await
            .len(),
        1,
        "the chat of the session's own server is used"
    );

    // The session is now one of another server than its chat's.
    session.set_server_id_for_tests(ssh_manager_core::shared::ServerId::new());

    assert!(crate::chat_file_backups::current_file_backups(&session)
        .await
        .is_empty());
    let emitter = TestEmitter::default();
    crate::chat_file_backups::record_file_backup(
        &session,
        &emitter,
        Uuid::new_v4(),
        true,
        (FILE, "/home/deploy/app.conf.smartssh-backup-2"),
        false,
    )
    .await;
    assert_eq!(store.count_file_backups(chat_id).await.unwrap(), 1);
    assert!(emitter.events.lock().unwrap().is_empty());
}
