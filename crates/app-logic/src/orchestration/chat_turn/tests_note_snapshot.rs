//! Issue #2047: a compacting chat turn keeps the note snapshot in step with
//! the system text.

use std::sync::atomic::Ordering;
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use ssh_manager_core::ai::{AiError, AiEvent};

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::tests_compaction::push_synthetic_rounds;
use super::*;
use crate::test_support::server_note_section;

/// Issue #2047: when the chat turn compacts, the system text takes over the
/// notes the model was told about and the session's snapshot follows.
#[tokio::test]
async fn test_compacting_chat_turn_replaces_the_note_snapshot_with_the_announced_notes() {
    let (mut session, _chat_store, _chat_session_id, _tmp_dir) =
        session_with_real_chat_persistence(vec![AiEvent::Done], MockSshTransport::default()).await;
    session.set_ai_provider_for_tests(Box::new(MockAiProvider::with_rounds(vec![
        vec![
            AiEvent::TextDelta("Zusammenfassung der alten Runden.".to_string()),
            AiEvent::Done,
        ],
        vec![AiEvent::Done],
    ])));
    session.set_model_context_window_tokens_for_tests(2_000);
    let note = |text| server_note_section(session.server_id, "web-01", text);
    let (old, new) = (note("ALT-NOTIZ"), note("NEUE-NOTIZ"));
    let parts = crate::compaction::SystemContextParts {
        base: "Basis".to_string(),
        note_sections: vec![old],
        language: crate::system_prompt::PromptLanguage::De,
        file_backups_section: String::new(),
    };
    session.ai.context.lock().await.system_context = parts.assemble();
    session.set_system_context_parts_for_tests(AsyncMutex::new(parts));
    push_synthetic_rounds(&session, 6, 5_000).await;
    *session.ai.announced_notes.lock().await = vec![new];

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;

    assert_eq!(
        session.ai.system_context_parts.lock().await.note_sections[0].text,
        "NEUE-NOTIZ"
    );
    let system = session.ai.context.lock().await.system_context.clone();
    assert!(
        system.contains("NEUE-NOTIZ") && !system.contains("ALT-NOTIZ"),
        "{system}"
    );
}

/// Issue #2047: the summary is stored and read again on resume, so the
/// summarizer gets no note text; the system text holds the notes.
#[tokio::test]
async fn test_compaction_summarizer_gets_no_note_text() {
    let (mut session, _chat_store, _chat_session_id, _tmp_dir) =
        session_with_real_chat_persistence(vec![AiEvent::Done], MockSshTransport::default()).await;
    let provider = MockAiProvider::with_rounds(vec![
        vec![
            AiEvent::TextDelta("Zusammenfassung".to_string()),
            AiEvent::Done,
        ],
        vec![AiEvent::Done],
    ]);
    let contexts = provider.received_contexts_handle();
    session.set_ai_provider_for_tests(Box::new(provider));
    session.set_model_context_window_tokens_for_tests(2_000);
    crate::orchestration::announce_note_changes(
        &session,
        std::future::ready(vec![server_note_section(
            session.server_id,
            "web-01",
            "ZWISCHEN-NOTIZ",
        )]),
        crate::orchestration::HistoryPlacement::Append { persist: true },
    )
    .await;
    push_synthetic_rounds(&session, 6, 5_000).await;

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
    )
    .await;

    let sent = contexts.lock().unwrap();
    let summarizer = format!("{:?}", sent[0].history);
    assert!(summarizer.contains("<note_change>"), "{summarizer}");
    assert!(!summarizer.contains("ZWISCHEN-NOTIZ"), "{summarizer}");
}

/// Issue #2047: only an answer of the provider closes the snapshot. After a
/// request that failed, the next send takes the current notes into the system
/// text instead of announcing them.
#[tokio::test]
async fn test_only_an_answer_of_the_provider_closes_the_note_snapshot() {
    let failed = || AiEvent::Error(AiError::NetworkError("offline".to_string()));
    let retrying = AiEvent::Retrying {
        attempt: 1,
        max_attempts: 3,
        delay_secs: 0,
    };
    for (events, stays_open) in [
        (vec![failed()], true),
        (vec![retrying, failed()], true),
        (
            vec![AiEvent::TextDelta("Hallo".to_string()), failed()],
            false,
        ),
        (vec![AiEvent::Done], false),
    ] {
        let session = test_session(events.clone(), MockSshTransport::default());
        session.ai.note_snapshot_open.store(true, Ordering::SeqCst);

        run_chat_turn(
            &session,
            Uuid::new_v4(),
            &TestEmitter::default(),
            &InMemoryProfileStore::default(),
            &ConfirmationRegistry::new(),
        )
        .await;

        assert_eq!(
            session.ai.note_snapshot_open.load(Ordering::SeqCst),
            stays_open,
            "{events:?}"
        );
        let added = crate::orchestration::announce_note_changes(
            &session,
            std::future::ready(vec![server_note_section(
                session.server_id,
                "web-01",
                "NEUE-NOTIZ",
            )]),
            crate::orchestration::HistoryPlacement::Append { persist: true },
        )
        .await;
        assert_eq!(added, !stays_open, "{events:?}");
        assert_eq!(
            !session
                .ai
                .system_context_parts
                .lock()
                .await
                .note_sections
                .is_empty(),
            stays_open,
            "{events:?}"
        );
    }
}
