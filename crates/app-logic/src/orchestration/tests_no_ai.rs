//! A session connected without an AI provider (Spec 0007): no AI call on
//! disconnect, the checks on an action decide as with one, and the note
//! history names the right author with and without a provider.

use std::sync::Arc;

use uuid::Uuid;

use ssh_manager_core::ai::{AiEvent, ChatMessage, MessageContent, Role};
use ssh_manager_core::profiles::{
    AiAction, NoteEditor, NoteTarget, NoteTargetSelector, ProfileStore,
};

use super::test_support::*;
use super::{
    generate_session_title_on_disconnect, handle_mcp_action_proposed,
    propose_note_from_chat_content, run_chat_turn, should_suggest_note_shrink,
    suggest_note_update_on_disconnect, NoApprovalObserver,
};
use crate::confirmation::ConfirmationRegistry;
use crate::dto::ActionUserDecision;
use crate::events::TestEmitter;
use crate::session::Session;

const RED_REASON: &str = "red: deletes data";

#[tokio::test]
async fn test_disconnect_without_ai_sets_no_title_and_suggests_no_note() {
    let (mut session, store, chat_session_id, _dir) =
        session_with_real_chat_persistence(vec![AiEvent::Done], MockSshTransport::default()).await;
    session.remove_chat_provider_for_tests();
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("uptime please".to_string()),
    });
    session
        .ai
        .commands_since_note_update
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let emitter = TestEmitter::default();

    generate_session_title_on_disconnect(&session, Uuid::new_v4(), &emitter).await;
    let suggested = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store_with_server(&session),
        &ConfirmationRegistry::new(),
        &CLOSE_WITH_SWITCH_ON,
    )
    .await;

    assert!(!suggested);
    // The local large-note hint stays.
    assert!(should_suggest_note_shrink(suggested, &CLOSE_WITH_SWITCH_ON));
    assert!(!store.has_title(chat_session_id).await.unwrap());
    assert!(emitter.events.lock().unwrap().is_empty());
}

/// Every event of one MCP command that waits for the user and is denied, and
/// how often the second opinion was asked. Ids differ per run and are left out.
async fn decide_mcp_command(with_chat_provider: bool, command: &str) -> (Vec<String>, usize) {
    let mut session = session_with_ai_provider_allowing_everything(
        MockAiProvider::new(vec![AiEvent::Done]),
        MockSshTransport::default(),
    );
    let second = MockAiProvider::new(vec![
        AiEvent::TextDelta(RED_REASON.to_string()),
        AiEvent::Done,
    ]);
    let asked = second.received_contexts_handle();
    session.set_risk_second_opinion_provider_for_tests(Some(Box::new(second)));
    session.set_risk_second_opinion_budget_for_tests(Some(Arc::new(
        ai_providers::ProviderBudgetGuard::new(),
    )));
    session.set_red_risk_always_confirm_for_tests(true);
    if !with_chat_provider {
        session.remove_chat_provider_for_tests();
    }
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    Box::pin(deny_when_asked(&session, command, &emitter, &confirmations)).await;

    let events = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|(name, payload)| {
            let mut payload = payload.clone();
            if let Some(object) = payload.as_object_mut() {
                for id in ["actionId", "sessionId", "id"] {
                    object.remove(id);
                }
            }
            format!("{name} {payload}")
        })
        .collect();
    let asked = asked.lock().unwrap().len();
    (events, asked)
}

async fn deny_when_asked(
    session: &Session,
    command: &str,
    emitter: &TestEmitter,
    confirmations: &ConfirmationRegistry<crate::state::ActionId, ActionUserDecision>,
) {
    let store = profile_store_with_server(session);
    let action = Box::pin(handle_mcp_action_proposed(
        session,
        Uuid::new_v4(),
        AiAction::SuggestCommand {
            command: command.to_string(),
        },
        emitter,
        &NoApprovalObserver,
        &store,
        confirmations,
        Some("client".to_string()),
    ));
    answer_when_asked(action, ActionUserDecision::Deny, emitter, confirmations).await;
}

/// Runs `action` and answers its confirmation with `decision`.
async fn answer_when_asked<F: std::future::Future>(
    action: F,
    decision: ActionUserDecision,
    emitter: &TestEmitter,
    confirmations: &ConfirmationRegistry<crate::state::ActionId, ActionUserDecision>,
) {
    let answer = async {
        loop {
            let id = emitter
                .events
                .lock()
                .unwrap()
                .iter()
                .find(|(name, _)| name == "chat-action-proposed")
                .and_then(|(_, payload)| payload["actionId"].as_str()?.parse().ok());
            // The waiter is registered around the time the event is emitted.
            if let Some(id) = id {
                if confirmations.resolve(&id, decision.clone()).is_ok() {
                    break;
                }
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(action, answer)
    })
    .await
    .expect("the action waits for the user and ends with the answer");
}

/// The origin of an approved note change reaches the history: an MCP proposal
/// names the client, with and without a chat provider. "Take over into note"
/// names the chat provider, or the user without one.
#[tokio::test]
async fn test_approved_note_changes_name_their_origin() {
    for (with_chat_provider, take_over_editor) in [(true, chat_editor()), (false, NoteEditor::User)]
    {
        let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
        if !with_chat_provider {
            session.remove_chat_provider_for_tests();
        }
        let store = profile_store_with_server(&session);
        let confirmations = ConfirmationRegistry::new();

        let emitter = TestEmitter::default();
        let proposal = Box::pin(handle_mcp_action_proposed(
            &session,
            Uuid::new_v4(),
            AiAction::ProposeNoteUpdate {
                target: NoteTargetSelector::CurrentServer,
                new_content: "from the client".to_string(),
            },
            &emitter,
            &NoApprovalObserver,
            &store,
            &confirmations,
            Some("client".to_string()),
        ));
        answer_when_asked(
            proposal,
            ActionUserDecision::Approve,
            &emitter,
            &confirmations,
        )
        .await;

        let emitter = TestEmitter::default();
        let take_over = Box::pin(propose_note_from_chat_content(
            &session,
            Uuid::new_v4(),
            "from the user".to_string(),
            &emitter,
            &store,
            &confirmations,
        ));
        answer_when_asked(
            take_over,
            ActionUserDecision::Approve,
            &emitter,
            &confirmations,
        )
        .await;

        assert_eq!(
            editor_of(&store, &session, "from the client").await,
            mcp_client_editor(),
            "with chat provider: {with_chat_provider}"
        );
        // The take-over appends to the existing note.
        assert_eq!(
            editor_of(&store, &session, "from the client\n\nfrom the user").await,
            take_over_editor,
            "with chat provider: {with_chat_provider}"
        );
    }
}

/// A note change the chat AI proposes in its turn names the chat provider.
#[tokio::test]
async fn test_note_proposal_of_the_chat_ai_names_the_chat_provider() {
    let session = test_session(
        vec![
            AiEvent::ActionProposed(AiAction::ProposeNoteUpdate {
                target: NoteTargetSelector::CurrentServer,
                new_content: "from the chat AI".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default(),
    );
    let store = profile_store_with_server(&session);
    let confirmations = ConfirmationRegistry::new();
    let emitter = TestEmitter::default();

    let turn = Box::pin(run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &store,
        &confirmations,
    ));
    answer_when_asked(turn, ActionUserDecision::Approve, &emitter, &confirmations).await;

    assert_eq!(
        editor_of(&store, &session, "from the chat AI").await,
        chat_editor()
    );
}

/// The author of the chat provider of [`test_session`].
fn chat_editor() -> NoteEditor {
    NoteEditor::Ai {
        provider: "test-provider".to_string(),
        model: "test-model".to_string(),
    }
}

fn mcp_client_editor() -> NoteEditor {
    NoteEditor::Ai {
        provider: "MCP client".to_string(),
        model: "unknown".to_string(),
    }
}

async fn editor_of(store: &dyn ProfileStore, session: &Session, content: &str) -> NoteEditor {
    store
        .list_note_revisions(NoteTarget::Server(session.server_id))
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.content == content)
        .unwrap_or_else(|| panic!("no revision with content {content:?}"))
        .edited_by
}

#[tokio::test]
async fn test_red_risk_and_second_opinion_decide_the_same_without_a_chat_provider() {
    // `wipefs` is red by the rules without being hard-blacklisted, so the
    // red-risk setting applies to it. `uptime` is red only by the second
    // opinion (and confirmed as an MCP action anyway).
    for command in ["wipefs -a /dev/sdb", "uptime"] {
        let with = Box::pin(decide_mcp_command(true, command)).await;
        let without = Box::pin(decide_mcp_command(false, command)).await;

        assert_eq!(with, without, "{command}");
        assert!(with.1 >= 1, "{command}: the second opinion is asked");
        assert!(
            with.0.iter().any(|e| e.contains("Confirm")),
            "{command}: {:?}",
            with.0
        );
    }
}

/// The origin alone names an MCP proposal; `persist` must not decide the
/// author, so it differs from "not from MCP" in two of the cases.
#[tokio::test]
async fn test_note_revision_editor_follows_the_origin_not_the_persist_flag() {
    for (with_chat_provider, other_editor) in [(true, chat_editor()), (false, NoteEditor::User)] {
        let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
        if !with_chat_provider {
            session.remove_chat_provider_for_tests();
        }
        let store = profile_store_with_server(&session);

        for (persist, from_mcp) in [(false, true), (true, true), (true, false), (false, false)] {
            let content = format!("note {persist} {from_mcp}");
            assert!(
                super::notes::execute_note_update(
                    &session,
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    NoteTargetSelector::CurrentServer,
                    content.clone(),
                    &TestEmitter::default(),
                    &store,
                    persist,
                    from_mcp,
                )
                .await
            );
            let expected = if from_mcp {
                mcp_client_editor()
            } else {
                other_editor.clone()
            };
            assert_eq!(
                editor_of(&store, &session, &content).await,
                expected,
                "with chat provider: {with_chat_provider}, {content}"
            );
        }
    }
}
