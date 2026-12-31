//! Issue #2120: when closing a tab sends the note suggestion request.

use super::*;

#[test]
fn test_mcp_session_never_gets_the_shrink_hint() {
    assert!(!should_suggest_note_shrink(
        false,
        &DisconnectNoteSuggestion {
            mcp_session: true,
            ..CLOSE_WITH_SWITCH_ON
        }
    ));
}

#[tokio::test]
async fn test_disconnect_suggestion_skipped_when_no_command_ran_since_start() {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    // A denied or blocked command is a `CommandResult` in the history but
    // never sets the flag.
    session
        .ai
        .context
        .lock()
        .await
        .history
        .push(command_result_message());
    session
        .ai
        .commands_since_note_update
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let suggested = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &profile_store_with_server(&session),
        &ConfirmationRegistry::new(),
        &CLOSE_WITH_SWITCH_ON,
    )
    .await;
    assert!(!suggested);
    assert!(contexts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn test_disconnect_suggestion_skipped_for_mcp_session_and_when_switched_off() {
    for options in [
        DisconnectNoteSuggestion {
            mcp_session: true,
            ..CLOSE_WITH_SWITCH_ON
        },
        DisconnectNoteSuggestion {
            enabled: false,
            ..CLOSE_WITH_SWITCH_ON
        },
    ] {
        let provider = MockAiProvider::new(vec![AiEvent::Done]);
        let contexts = provider.received_contexts_handle();
        let session = session_with_ai_provider(provider, MockSshTransport::default());
        let emitter = TestEmitter::default();
        let suggested = suggest_note_update_on_disconnect(
            &session,
            Uuid::new_v4(),
            &emitter,
            &profile_store_with_server(&session),
            &ConfirmationRegistry::new(),
            &options,
        )
        .await;
        assert!(!suggested, "{options:?}");
        assert!(contexts.lock().unwrap().is_empty(), "{options:?}");
        assert!(emitter.events.lock().unwrap().is_empty(), "{options:?}");
    }
}

#[tokio::test]
async fn test_disconnect_suggestion_skipped_when_the_stored_note_cannot_be_loaded() {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    // No server row in the store.
    let suggested = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
        &CLOSE_WITH_SWITCH_ON,
    )
    .await;
    assert!(!suggested);
    assert!(contexts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn test_disconnect_request_contains_the_current_stored_note() {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let store = InMemoryProfileStore::new().with_server(
        ServerBuilder::new()
            .id(session.server_id)
            .notes("NEWER-NOTE-LINE")
            .build(),
    );
    suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &store,
        &ConfirmationRegistry::new(),
        &CLOSE_WITH_SWITCH_ON,
    )
    .await;
    let recorded = contexts.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert!(
        recorded[0].system_context.contains("NEWER-NOTE-LINE"),
        "{}",
        recorded[0].system_context
    );
}

/// Issue #2047: the request shows the stored note in the system text, so an
/// older note entry in the history must not override it.
#[tokio::test]
async fn test_disconnect_request_has_no_outdated_note_entry() {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    let store = InMemoryProfileStore::new().with_server(
        ServerBuilder::new()
            .id(session.server_id)
            .notes("NEWER-NOTE-LINE")
            .build(),
    );
    crate::orchestration::announce_note_changes(
        &session,
        std::future::ready(vec![crate::test_support::server_note_section(
            session.server_id,
            "web-1",
            "OUTDATED-LINE",
        )]),
        crate::orchestration::HistoryPlacement::Append { persist: true },
    )
    .await;
    suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &store,
        &ConfirmationRegistry::new(),
        &CLOSE_WITH_SWITCH_ON,
    )
    .await;
    let recorded = contexts.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].system_context.contains("NEWER-NOTE-LINE"));
    let history = format!("{:?}", recorded[0].history);
    assert!(history.contains("<note_change>"), "{history}");
    assert!(!history.contains("OUTDATED-LINE"), "{history}");
    // The transcript keeps it, and the record follows the system text.
    let kept = format!("{:?}", session.ai.context.lock().await.history);
    assert!(kept.contains("OUTDATED-LINE"), "{kept}");
    assert!(session.ai.announced_notes.lock().await[0]
        .text
        .contains("NEWER-NOTE-LINE"));
}

#[tokio::test]
async fn test_disconnect_suggestion_identical_to_the_stored_note_is_not_shown() {
    let session = session_with_ai_provider(
        MockAiProvider::new(vec![note_proposal("same text")]),
        MockSshTransport::default(),
    );
    let store = InMemoryProfileStore::new().with_server(
        ServerBuilder::new()
            .id(session.server_id)
            .notes("same text")
            .build(),
    );
    let emitter = TestEmitter::default();
    let suggested = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &store,
        &ConfirmationRegistry::new(),
        &CLOSE_WITH_SWITCH_ON,
    )
    .await;
    assert!(!suggested);
    assert!(emitter.events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn test_applied_note_update_resets_the_gate_and_a_rejected_one_does_not() {
    let session = session_with_ai_provider(
        MockAiProvider::new(vec![AiEvent::Done]),
        MockSshTransport::default(),
    );
    let store = profile_store_with_server(&session);
    let flag = &session.ai.commands_since_note_update;
    let is_set = || flag.load(std::sync::atomic::Ordering::SeqCst);
    assert!(is_set());
    // A failed update (unknown target row for a group) is not an applied one.
    let emitter = TestEmitter::default();
    let rejected = std::sync::atomic::AtomicBool::new(false);
    let refusal = NoteRefusal {
        ledger_source: ssh_manager_core::audit::LedgerSource::Ai,
        earlier_rejection: &rejected,
        toast: false,
    };
    execute_note_update(
        &session,
        Uuid::new_v4(),
        Uuid::new_v4(),
        NoteTargetSelector::CurrentServerGroup,
        "x".to_string(),
        &emitter,
        &store,
        false,
        &crate::orchestration::proposal_base::ProposalBase::Unknown,
        &refusal,
    )
    .await;
    assert!(is_set(), "a failed update must not reset the gate");
    execute_note_update(
        &session,
        Uuid::new_v4(),
        Uuid::new_v4(),
        NoteTargetSelector::CurrentServer,
        "x".to_string(),
        &emitter,
        &store,
        false,
        &read_note_base(NoteTargetSelector::CurrentServer, &session, &store).await,
        &refusal,
    )
    .await;
    assert!(!is_set(), "an applied update resets the gate");
}

/// Zusammenspiel-Design (Aufgabenstellung, Abschnitt 4): reine
/// Prioritäts-Logik, direkt getestet, damit ihre Semantik nicht nur
/// implizit über die (schwerer aufzusetzende) `commands::disconnect`-
/// Verdrahtung geprüft wird.
#[test]
fn test_should_suggest_note_shrink_reflects_update_suggestion_priority() {
    assert!(
        should_suggest_note_shrink(false, &CLOSE_WITH_SWITCH_ON),
        "kein Update-Vorschlag lief -> der Kürzungs-Vorschlag darf laufen"
    );
    assert!(
        !should_suggest_note_shrink(true, &CLOSE_WITH_SWITCH_ON),
        "der Update-Vorschlag hat bereits einen Dialog gezeigt -> der Kürzungs-Vorschlag \
         muss für DIESES Verbindungsende ausfallen (nie zwei konkurrierende Notiz-Dialoge)"
    );
}

/// The local pseudo-server has no `servers` row: its notes come with the
/// options, and the request still goes out with the current text.
#[tokio::test]
async fn test_disconnect_request_for_the_local_server_contains_its_notes() {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let mut session = session_with_ai_provider(provider, MockSshTransport::default());
    session.set_server_id_for_tests(crate::dto::LOCAL_SERVER_ID);
    let options = DisconnectNoteSuggestion {
        local_notes: Some(LocalNotes {
            server_name: "Localhost".to_string(),
            notes: Some("LOCAL-NOTE-LINE".to_string()),
        }),
        ..CLOSE_WITH_SWITCH_ON
    };
    suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        &ConfirmationRegistry::new(),
        &options,
    )
    .await;
    // Recorded as the local server's section, so the next message does not
    // announce the unchanged note.
    assert_eq!(
        *session.ai.announced_notes.lock().await,
        [crate::test_support::server_note_section(
            crate::dto::LOCAL_SERVER_ID,
            "Localhost",
            "LOCAL-NOTE-LINE",
        )]
    );
    let contexts = contexts.lock().unwrap();
    assert_eq!(contexts.len(), 1, "the request is sent");
    assert!(contexts[0].system_context.contains("LOCAL-NOTE-LINE"));
}

async fn local_close_with_proposal(proposal: &str, notes: Option<&str>) -> (bool, usize, usize) {
    let provider = MockAiProvider::new(vec![note_proposal(proposal)]);
    let contexts = provider.received_contexts_handle();
    let mut session = session_with_ai_provider(provider, MockSshTransport::default());
    session.set_server_id_for_tests(crate::dto::LOCAL_SERVER_ID);
    let options = DisconnectNoteSuggestion {
        local_notes: Some(LocalNotes {
            server_name: "Localhost".to_string(),
            notes: notes.map(str::to_string),
        }),
        ..CLOSE_WITH_SWITCH_ON
    };
    let emitter = TestEmitter::default();
    let suggested = tokio::time::timeout(
        ISSUE_107_TEST_TIMEOUT,
        suggest_note_update_on_disconnect(
            &session,
            Uuid::new_v4(),
            &emitter,
            &InMemoryProfileStore::default(),
            &ConfirmationRegistry::new(),
            &options,
        ),
    )
    .await
    .expect("ends without a dialog");
    let sent = contexts.lock().unwrap().len();
    let events = emitter.events.lock().unwrap().len();
    (suggested, sent, events)
}

#[tokio::test]
async fn test_disconnect_suggestion_identical_to_the_local_note_is_not_shown() {
    let (suggested, sent, events) =
        local_close_with_proposal("same local text", Some("same local text")).await;
    assert_eq!(sent, 1);
    assert!(!suggested);
    assert_eq!(events, 0);
}

#[tokio::test]
async fn test_disconnect_request_not_sent_when_the_local_notes_are_unreadable() {
    let (suggested, sent, events) = local_close_with_proposal("x", None).await;
    assert!(!suggested);
    assert_eq!(sent, 0, "no request with an unreadable note");
    assert_eq!(events, 0);
}

/// An unchanged echo of a note with a redactable value comes back redacted
/// and must not count as a change (applying it would store the placeholder).
#[tokio::test]
async fn test_disconnect_suggestion_redaction_echo_of_the_stored_note_is_not_shown() {
    let note = format!("Notiz: password={SECRET_0096} ok");
    let session = session_with_ai_provider(
        MockAiProvider::new(vec![note_proposal(&note)]),
        MockSshTransport::default(),
    );
    let store = InMemoryProfileStore::new().with_server(
        ServerBuilder::new()
            .id(session.server_id)
            .notes(&note)
            .build(),
    );
    let emitter = TestEmitter::default();
    let suggested = tokio::time::timeout(
        ISSUE_107_TEST_TIMEOUT,
        suggest_note_update_on_disconnect(
            &session,
            Uuid::new_v4(),
            &emitter,
            &store,
            &ConfirmationRegistry::new(),
            &CLOSE_WITH_SWITCH_ON,
        ),
    )
    .await
    .expect("ends without a dialog");
    assert!(!suggested);
    assert!(emitter.events.lock().unwrap().is_empty());
}
