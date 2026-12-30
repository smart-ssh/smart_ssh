//! Issue #2110: an approved file write or note update is refused when its
//! target changed after the proposal the user reviewed.

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::profiles::ProfileStore;
use ssh_manager_core::shared::ServerId;
use ssh_manager_core::ssh::mock::MockSftpSession;
use ssh_manager_core::ssh::SftpSession;
use ssh_manager_core::testing::ServerBuilder;

use crate::activity::{ActivityDecisionOutcome, ActivityEventKind};
use crate::events::TestEmitter;
use crate::orchestration::proposal_base::ProposalBase;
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
    assert_eq!(error["code"], "ACTION_BASE_CHANGED_FILE");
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

/// Same size and same modification time, different bytes: only the content
/// hash can tell.
#[tokio::test]
async fn test_file_changed_to_the_same_size_and_mtime_is_not_written() {
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let events = run_with_change(&session, &InMemoryProfileStore::default(), || async {
        sftp.replace_content_keeping_mtime(PATH, b"abc".to_vec());
    })
    .await;
    assert_eq!(
        error_event(&events).unwrap()["code"],
        "ACTION_BASE_CHANGED_FILE"
    );
    assert_eq!(sftp.file_content(PATH), Some(b"abc".to_vec()));
}

/// A touched file with the same content is the file the user reviewed.
#[tokio::test]
async fn test_touched_but_identical_file_is_written() {
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let events = run_with_change(&session, &InMemoryProfileStore::default(), || async {
        sftp.touch(PATH);
    })
    .await;
    assert!(error_event(&events).is_none(), "{events:?}");
    assert_eq!(sftp.file_content(PATH), Some(b"new".to_vec()));
}

/// The comparison itself, without the write path's own check behind it.
#[tokio::test]
async fn test_file_base_comparison_uses_the_hash_and_fails_closed() {
    use crate::orchestration::proposal_base::BaseCheck;
    use crate::orchestration::remote_files::base_check::{check_file_base, read_file_base};
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let reviewed = read_file_base(&session, PATH).await;
    assert_eq!(
        check_file_base(&session, PATH, &reviewed).await,
        BaseCheck::Unchanged
    );
    sftp.touch(PATH);
    assert_eq!(
        check_file_base(&session, PATH, &reviewed).await,
        BaseCheck::Unchanged,
        "same content, new mtime"
    );
    sftp.replace_content_keeping_mtime(PATH, b"abc".to_vec());
    sftp.touch(PATH);
    assert_eq!(
        check_file_base(&session, PATH, &reviewed).await,
        BaseCheck::Changed
    );
    // The base was read at the proposal, the re-read fails now: refuse.
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let reviewed = read_file_base(&session, PATH).await;
    let _ = sftp.clone().with_stat_permission_denied_after(PATH, 0);
    assert_eq!(
        check_file_base(&session, PATH, &reviewed).await,
        BaseCheck::Changed
    );
    // Nothing was read at the proposal: not checked, as before.
    assert_eq!(
        check_file_base(&session, PATH, &ProposalBase::Unknown).await,
        BaseCheck::NotVerifiable
    );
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
    assert_eq!(
        error_event(&events).unwrap()["code"],
        "ACTION_BASE_CHANGED_FILE"
    );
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

/// A file beside the target, so that the folders above it exist.
fn sftp_with_folders() -> MockSftpSession {
    MockSftpSession::new().with_file("/home/deploy/other", b"x".to_vec())
}

/// The same content and size, but the folder now is a link: the write would
/// land in a file nobody reviewed. Only the location can tell.
#[tokio::test]
async fn test_file_behind_a_swapped_link_is_not_written() {
    let sftp = sftp_with_folders().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let events = run_with_change(&session, &InMemoryProfileStore::default(), || async {
        sftp.replace_with_link("/home/deploy", "/srv/elsewhere");
    })
    .await;
    assert_eq!(
        error_event(&events).unwrap_or_else(|| panic!("a refusal: {events:?}"))["code"],
        "ACTION_BASE_CHANGED_FILE"
    );
    assert_eq!(sftp.file_content(PATH), Some(b"old".to_vec()));
    assert!(
        !sftp.calls().iter().any(|c| c.starts_with("write_file")),
        "{:?}",
        sftp.calls()
    );
}

#[tokio::test]
async fn test_absent_file_behind_a_new_link_is_not_created() {
    let sftp = sftp_with_folders();
    let session = write_session(&sftp);
    let events = run_with_change(&session, &InMemoryProfileStore::default(), || async {
        sftp.replace_with_link("/home/deploy", "/srv/elsewhere");
    })
    .await;
    assert_eq!(
        error_event(&events).unwrap_or_else(|| panic!("a refusal: {events:?}"))["code"],
        "ACTION_BASE_CHANGED_FILE"
    );
    assert_eq!(sftp.paths(), vec!["/home/deploy/other".to_string()]);
}

/// The check ahead of the write flow: another location is a change, and a base
/// without a location never counts as verified.
#[tokio::test]
async fn test_file_base_comparison_includes_the_location() {
    use crate::orchestration::proposal_base::BaseCheck;
    use crate::orchestration::remote_files::base_check::{check_file_base, read_file_base};
    let sftp = sftp_with_folders().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let reviewed = read_file_base(&session, PATH).await;
    let mut unlocated = reviewed.clone();
    let ProposalBase::File(file) = &mut unlocated else {
        panic!("{reviewed:?}");
    };
    file.location = None;
    assert_eq!(
        check_file_base(&session, PATH, &unlocated).await,
        BaseCheck::NotVerifiable
    );
    sftp.replace_with_link("/home/deploy", "/srv/elsewhere");
    assert_eq!(
        check_file_base(&session, PATH, &reviewed).await,
        BaseCheck::Changed
    );
}

/// A link that was there when the write was proposed is no change.
#[tokio::test]
async fn test_file_behind_an_unchanged_link_is_written() {
    let sftp = sftp_with_folders()
        .with_file(PATH, b"old".to_vec())
        .with_link("/home", "/data/home");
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
    assert_eq!(error["code"], "ACTION_BASE_CHANGED_NOTE");
    assert_eq!(stored_note(&store, id).await, "edited by the user");
}

#[tokio::test]
async fn test_unchanged_note_is_updated_as_before() {
    let (session, store, id) = note_session();
    let events = run_with_change(&session, &store, || async {}).await;
    assert!(error_event(&events).is_none(), "{events:?}");
    assert_eq!(stored_note(&store, id).await, "AI note");
}

/// Proposes `action` through `handle_action_proposed`; `change` runs after
/// the card was shown and before the user approves. Returns what the session
/// reported to its activity observers and the "earlier rejection" flag.
async fn propose_with_change<F, Fut>(
    session: Session,
    store: &InMemoryProfileStore,
    action: AiAction,
    change: F,
) -> (Vec<ActivityEventKind>, bool)
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let (session, rx) = super::tests_activity::observed(session);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let flag = test_fresh_rejection_flag();
    let propose = handle_action_proposed(
        &session,
        Uuid::new_v4(),
        action,
        &emitter,
        &NoApprovalObserver,
        store,
        &confirmations,
        ActionOrigin::Internal,
        flag,
    );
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
    tokio::join!(propose, responder);
    session
        .emit_session_ended(crate::activity::SessionEndReason::Closed)
        .await;
    let mut kinds = Vec::new();
    loop {
        let Ok(event) = rx.recv_timeout(super::tests_activity::WAIT) else {
            panic!("no further event, got {kinds:?}");
        };
        if matches!(event.kind, ActivityEventKind::SessionEnded { .. }) {
            break;
        }
        kinds.push(event.kind);
    }
    (kinds, flag.load(std::sync::atomic::Ordering::SeqCst))
}

fn write_action() -> AiAction {
    AiAction::WriteRemoteFile {
        path: PATH.to_string(),
        content: "new".to_string(),
    }
}

#[tokio::test]
async fn test_refused_write_is_recorded_as_failed_and_marks_the_reply() {
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let session = write_session(&sftp);
    let (kinds, flagged) = propose_with_change(
        session,
        &InMemoryProfileStore::default(),
        write_action(),
        || async { sftp.replace_content_keeping_mtime(PATH, b"abc".to_vec()) },
    )
    .await;
    assert!(
        kinds.iter().any(|k| matches!(
            k,
            ActivityEventKind::FileWriteFailed { error_code, .. } if error_code == "ACTION_BASE_CHANGED_FILE"
        )),
        "{kinds:?}"
    );
    assert!(!kinds
        .iter()
        .any(|k| matches!(k, ActivityEventKind::FileWritten { .. })));
    assert!(flagged, "a later action of the reply must ask");
}

#[tokio::test]
async fn test_written_file_event_says_whether_the_base_was_verified() {
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let (kinds, flagged) = propose_with_change(
        write_session(&sftp),
        &InMemoryProfileStore::default(),
        write_action(),
        || async {},
    )
    .await;
    assert!(!flagged);
    assert!(kinds.iter().any(|k| matches!(
        k,
        ActivityEventKind::FileWritten {
            base_verified: true,
            ..
        }
    )));
    // A base that could not be read at the proposal is not claimed as verified.
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    let _ = sftp.clone().with_stat_permission_denied_after(PATH, 0);
    let (kinds, _) = propose_with_change(
        write_session(&sftp),
        &InMemoryProfileStore::default(),
        write_action(),
        || async {},
    )
    .await;
    assert!(
        !kinds.iter().any(|k| matches!(
            k,
            ActivityEventKind::FileWritten {
                base_verified: true,
                ..
            }
        )),
        "{kinds:?}"
    );
}

/// A proposal for which nothing was readable is written as before.
#[tokio::test]
async fn test_write_without_a_readable_base_is_not_refused() {
    let sftp = MockSftpSession::new().with_file(PATH, b"old".to_vec());
    // Only the stat of the proposal fails; the later ones work.
    let _ = sftp.clone().with_stat_failure_after(PATH, 0);
    let events = run_with_change(
        &write_session(&sftp),
        &InMemoryProfileStore::default(),
        || async {},
    )
    .await;
    assert!(error_event(&events).is_none(), "{events:?}");
    assert_eq!(sftp.file_content(PATH), Some(b"new".to_vec()));
}

#[tokio::test]
async fn test_refused_note_update_is_recorded_and_marks_the_reply() {
    let (session, store, id) = note_session();
    let action = AiAction::ProposeNoteUpdate {
        target: NoteTargetSelector::CurrentServer,
        new_content: "AI note".to_string(),
    };
    let (kinds, flagged) = propose_with_change(session, &store, action, || async {
        let mut server = store.get_server(&id).await.unwrap();
        server.notes = "edited by the user".to_string();
        store.update_server(&server).await.unwrap();
    })
    .await;
    assert!(
        kinds.iter().any(|k| matches!(
            k,
            ActivityEventKind::Decision {
                outcome: ActivityDecisionOutcome::Rejected,
                code: Some(code),
                ..
            } if code == "ACTION_BASE_CHANGED_NOTE"
        )),
        "{kinds:?}"
    );
    assert!(flagged, "a later action of the reply must ask");
    assert_eq!(stored_note(&store, id).await, "edited by the user");
}
