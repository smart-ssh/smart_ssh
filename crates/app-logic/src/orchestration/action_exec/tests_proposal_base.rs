//! Issue #2110: an approved file write or note update is refused when its
//! target changed after the proposal the user reviewed.

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::profiles::ProfileStore;
use ssh_manager_core::shared::ServerId;
use ssh_manager_core::ssh::mock::MockSftpSession;
use ssh_manager_core::ssh::SftpSession;
use ssh_manager_core::testing::ServerBuilder;

use crate::events::TestEmitter;
use crate::orchestration::run_chat_turn;

use super::super::test_support::*;
use super::*;

const PATH: &str = "/home/deploy/app.conf";

/// Runs a chat turn with `action`; `change` runs after the proposal card was
/// shown and before the user approves.
async fn run_with_change<F, Fut>(
    session: &Session,
    store: &InMemoryProfileStore,
    change: F,
) -> Vec<(String, serde_json::Value)>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let turn = run_chat_turn(session, Uuid::new_v4(), &emitter, store, &confirmations);
    let responder = async {
        loop {
            if emitter
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|(name, _)| name == "chat-action-proposed")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        change().await;
        approve_first_proposed_action(&emitter, &confirmations).await;
    };
    tokio::join!(turn, responder);
    let events = emitter.events.lock().unwrap().clone();
    events
}

fn write_session(sftp: &MockSftpSession) -> Session {
    let session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::WriteRemoteFile {
                path: PATH.to_string(),
                content: "new".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default(),
    );
    futures::executor::block_on(session.set_sftp_for_tests(Box::new(sftp.clone())));
    session
}

fn error_event(events: &[(String, serde_json::Value)]) -> Option<&serde_json::Value> {
    events
        .iter()
        .find(|(name, _)| name == "chat-error")
        .map(|(_, payload)| payload)
}

#[tokio::test]
async fn test_file_changed_since_the_proposal_is_not_written() {
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let mut other = sftp.clone();
    let events = run_with_change(&session, &InMemoryProfileStore::default(), || async {
        other.write_file(PATH, b"edited meanwhile").await.unwrap();
    })
    .await;
    let error = error_event(&events).unwrap_or_else(|| panic!("a refusal"));
    assert_eq!(error["code"], "ACTION_BASE_CHANGED");
    assert!(error["message"].as_str().unwrap().contains("changed"));
    assert_eq!(
        sftp.file_content(PATH),
        Some(b"edited meanwhile".to_vec()),
        "nothing is written"
    );
    assert!(
        !events.iter().any(|(name, _)| name == "chat-action-result"),
        "{events:?}"
    );
}

/// Same size, different bytes: only the content hash can tell (the size
/// fallback would not).
#[tokio::test]
async fn test_file_changed_to_the_same_size_is_not_written() {
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let mut other = sftp.clone();
    let events = run_with_change(&session, &InMemoryProfileStore::default(), || async {
        other.write_file(PATH, b"new").await.unwrap();
        other.write_file(PATH, b"abc").await.unwrap();
    })
    .await;
    assert_eq!(error_event(&events).unwrap()["code"], "ACTION_BASE_CHANGED");
    assert_eq!(sftp.file_content(PATH), Some(b"abc".to_vec()));
}

#[tokio::test]
async fn test_file_created_since_the_proposal_is_not_overwritten() {
    let sftp = MockSftpSession::new();
    let session = write_session(&sftp);
    let mut other = sftp.clone();
    let events = run_with_change(&session, &InMemoryProfileStore::default(), || async {
        other.write_file(PATH, b"appeared").await.unwrap();
    })
    .await;
    assert_eq!(error_event(&events).unwrap()["code"], "ACTION_BASE_CHANGED");
    assert_eq!(sftp.file_content(PATH), Some(b"appeared".to_vec()));
}

#[tokio::test]
async fn test_unchanged_file_is_written_as_before() {
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let events = run_with_change(&session, &InMemoryProfileStore::default(), || async {}).await;
    assert!(error_event(&events).is_none(), "{events:?}");
    assert_eq!(sftp.file_content(PATH), Some(b"new".to_vec()));
}

fn note_session() -> (Session, InMemoryProfileStore, ServerId) {
    let session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::ProposeNoteUpdate {
                target: NoteTargetSelector::CurrentServer,
                new_content: "AI note".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default(),
    );
    let server_id = session.server_id;
    let store = InMemoryProfileStore::new().with_server(
        ServerBuilder::new()
            .id(server_id)
            .name("srv")
            .notes("original")
            .build(),
    );
    (session, store, server_id)
}

async fn stored_note(store: &InMemoryProfileStore, id: ServerId) -> String {
    store.get_server(&id).await.unwrap().notes
}

#[tokio::test]
async fn test_note_edited_since_the_suggestion_is_not_updated() {
    let (session, store, id) = note_session();
    let events = run_with_change(&session, &store, || async {
        let mut server = store.get_server(&id).await.unwrap();
        server.notes = "edited by the user".to_string();
        store.update_server(&server).await.unwrap();
    })
    .await;
    let error = error_event(&events).unwrap_or_else(|| panic!("a refusal"));
    assert_eq!(error["code"], "ACTION_BASE_CHANGED");
    assert_eq!(stored_note(&store, id).await, "edited by the user");
}

#[tokio::test]
async fn test_unchanged_note_is_updated_as_before() {
    let (session, store, id) = note_session();
    let events = run_with_change(&session, &store, || async {}).await;
    assert!(error_event(&events).is_none(), "{events:?}");
    assert_eq!(stored_note(&store, id).await, "AI note");
}
