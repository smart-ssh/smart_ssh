use super::*;

#[tokio::test(start_paused = true)]
async fn test_issue_107_disconnect_suggestion_timeout_leaves_no_entry_and_rejects_late_resolve() {
    let session = disconnect_session_with_note_proposal();
    let emitter = TestEmitter::default();
    let profile_store = profile_store_with_server(&session);
    let confirmations = ConfirmationRegistry::new();

    let flow = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
        &CLOSE_WITH_SWITCH_ON,
    );
    let advancer = async {
        let action_id = await_registered_suggestion(&emitter, &confirmations).await;
        tokio::time::advance(PENDING_ACTION_CONFIRM_TIMEOUT + std::time::Duration::from_secs(1))
            .await;
        action_id
    };
    let (suggested, action_id) = tokio::join!(flow, advancer);

    assert!(suggested, "der Vorschlag wurde emittiert");
    assert!(!confirmations.contains(&action_id));
    assert!(
        confirmations
            .resolve(&action_id, ActionUserDecision::Approve)
            .is_err(),
        "nach dem Timeout muss ein spätes `resolve` fehlschlagen"
    );
    assert!(
        profile_store.note_revisions.lock().unwrap().is_empty(),
        "ein Timeout gilt als Ablehnung"
    );
    assert_expired_event_emitted(&emitter, action_id);
}

/// Issue #628: the timeout tells the frontend which card expired.
fn assert_expired_event_emitted(emitter: &TestEmitter, action_id: ActionId) {
    let events = emitter.events.lock().unwrap();
    let expired: Vec<_> = events
        .iter()
        .filter(|(name, _)| name == "note-update-expired")
        .collect();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].1["actionId"], action_id.to_string());
}

#[tokio::test(start_paused = true)]
async fn test_issue_107_note_shrink_timeout_leaves_no_entry_and_rejects_late_resolve() {
    let provider = shrink_provider();
    let redactor = DefaultOutputRedactor::new();
    let server_id = ServerId::new();
    let profile_store = crate::test_support::InMemoryProfileStore::new()
        .with_server(server_with_notes(server_id, "Unveränderte Notiz."));
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let target = shrink_target(&profile_store, server_id);
    let budget = ai_providers::ProviderBudgetGuard::new();

    let flow = execute_note_shrink_request(
        Uuid::new_v4(),
        server_id,
        &provider,
        &budget,
        &redactor,
        &emitter,
        &target,
        &confirmations,
        None,
        PromptLanguage::De,
    );
    let advancer = async {
        let action_id = await_registered_suggestion(&emitter, &confirmations).await;
        tokio::time::advance(PENDING_ACTION_CONFIRM_TIMEOUT + std::time::Duration::from_secs(1))
            .await;
        action_id
    };
    let ((), action_id) = tokio::join!(flow, advancer);

    assert!(!confirmations.contains(&action_id));
    assert!(confirmations
        .resolve(&action_id, ActionUserDecision::Approve)
        .is_err());
    assert_eq!(
        profile_store.get_server(&server_id).await.unwrap().notes,
        "Unveränderte Notiz."
    );
    assert_expired_event_emitted(&emitter, action_id);
}

/// Der Vorschlag beim Verbindungsende ist app-weit (Spec 0010, Abschnitt
/// 2, Punkt 6) — der Tab-Indikator darf weder während des Wartens noch
/// danach gesetzt sein. Geprüft wird in dem Moment, in dem der Ablauf
/// nachweislich auf die Entscheidung wartet.
///
/// Die Notiz-Kürzung bekommt keine `Session` übergeben und kann den
/// Indikator deshalb gar nicht setzen; ihr Guard
/// (`RegisteredConfirmation`) hält ebenfalls keine.
#[tokio::test]
async fn test_issue_107_disconnect_suggestion_never_sets_the_pending_action_indicator() {
    let session = disconnect_session_with_note_proposal();
    let emitter = TestEmitter::default();
    let profile_store = profile_store_with_server(&session);
    let confirmations = ConfirmationRegistry::new();

    let flow = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
        &CLOSE_WITH_SWITCH_ON,
    );
    let responder = async {
        let action_id = await_registered_suggestion(&emitter, &confirmations).await;
        // Ein paar weitere Runden, damit der Ablauf sicher im Warten steckt.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            *session.conn.pending_action.lock().unwrap(),
            None,
            "eine app-weite Notiz-Benachrichtigung darf keinen Tab-Indikator setzen"
        );
        confirmations
            .resolve(&action_id, ActionUserDecision::Deny)
            .unwrap();
    };
    let (suggested, ()) = tokio::time::timeout(ISSUE_107_TEST_TIMEOUT, async {
        tokio::join!(flow, responder)
    })
    .await
    .expect("der Ablauf muss nach der Ablehnung enden");

    assert!(suggested);
    assert_eq!(*session.conn.pending_action.lock().unwrap(), None);
}

/// Issue #330: Titel- und Abschluss-Instruktion folgen der Prompt-Sprache.
#[test]
fn test_title_and_disconnect_instructions_follow_the_prompt_language() {
    use crate::system_prompt::{prompt_language, PromptLanguage};
    let lang = |c: &str| prompt_language(Some(&serde_json::json!(c)), None);
    let de_title = super::title_generation_instruction(PromptLanguage::De);
    assert!(!de_title.contains("beendet"));
    assert!(de_title.starts_with("Fasse den Zweck"));
    let en_title = super::title_generation_instruction(PromptLanguage::En);
    assert!(!en_title.contains("ending now"));
    assert!(en_title.starts_with("Summarize the purpose"));
    assert!(!en_title.contains("Always respond in"));
    assert_eq!(
        super::title_generation_instruction(lang("fr")),
        format!("{en_title} Always respond in French.")
    );
    assert_eq!(super::title_generation_instruction(lang("xx")), en_title);

    let de = super::disconnect_completion_instruction(PromptLanguage::De);
    assert!(de.contains("künftige Sitzungen"));
    let en = super::disconnect_completion_instruction(PromptLanguage::En);
    assert!(en.starts_with("The session is ending now"));
    assert_eq!(
        super::disconnect_completion_instruction(lang("fr")),
        format!("{en} Always respond in French.")
    );
    assert_eq!(super::disconnect_completion_instruction(lang("xx")), en);
}

/// Issue #359: Abschluss- und Kürzen-Instruktion beschreiben in beiden
/// Sprachen dasselbe Notiz-Format und folgen der Prompt-Sprache.
#[test]
fn test_disconnect_and_shrink_instructions_carry_the_note_format_in_both_languages() {
    use crate::system_prompt::{NOTE_FORMAT_DE, NOTE_FORMAT_EN};
    let d_de = super::disconnect_completion_instruction(PromptLanguage::De);
    let d_en = super::disconnect_completion_instruction(PromptLanguage::En);
    let s_de = super::note_shrink_instruction(PromptLanguage::De);
    let s_en = super::note_shrink_instruction(PromptLanguage::En);
    for text in [&d_de, &s_de] {
        assert!(text.contains(NOTE_FORMAT_DE));
        assert!(text.contains("7.500 Zeichen"));
        assert!(!text.contains("getroffene Entscheidungen"));
    }
    for text in [&d_en, &s_en] {
        assert!(text.contains(NOTE_FORMAT_EN));
        assert!(text.contains("7,500 characters"));
        assert!(!text.contains("decisions made"));
    }
    assert!(s_en.starts_with("Rewrite the following"));
    assert!(s_de.starts_with("Schreibe die folgende"));
    assert!(
        super::note_shrink_instruction(crate::system_prompt::prompt_language(
            Some(&serde_json::json!("fr")),
            None
        ))
        .ends_with("Always respond in French.")
    );
}

/// Issue #359: die Kürzen-Anfrage nutzt die englische Instruktion für
/// Englisch.
#[tokio::test]
async fn test_summarize_note_for_shrink_uses_the_prompt_language_instruction() {
    let provider = MockAiProvider::new(vec![AiEvent::TextDelta("x".to_string()), AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let redactor = DefaultOutputRedactor::new();
    let budget = ai_providers::ProviderBudgetGuard::new();
    let emitter = TestEmitter::default();
    summarize_note_for_shrink(
        &provider,
        &budget,
        &emitter,
        Uuid::new_v4(),
        &redactor,
        "srv",
        "note",
        PromptLanguage::En,
    )
    .await;
    let sent = contexts.lock().unwrap();
    let MessageContent::Text(text) = &sent[0].history[0].content else {
        panic!("expected text");
    };
    assert!(text.starts_with("Rewrite the following"), "{text}");
}

// --- Issue #564: disconnect note-update request goes through sealing ---

/// Extension whose content cannot be resolved, so sealing fails.
struct GoneExt;

#[async_trait::async_trait]
impl crate::chat_content_extension::ChatContentExtension for GoneExt {
    fn name(&self) -> &str {
        "files"
    }
    fn take_pending(
        &self,
        _s: Uuid,
        _id: &str,
    ) -> Option<crate::chat_content_extension::PendingContent> {
        None
    }
    async fn persist(
        &self,
        _s: Uuid,
        _part_id: &str,
        _b: Vec<ssh_manager_core::ai::RedactedBlock>,
    ) -> Result<(), crate::chat_content_extension::ChatContentError> {
        Ok(())
    }
    async fn resolve(
        &self,
        _s: Uuid,
        _part: &ssh_manager_core::ai::ExtensionPart,
    ) -> Result<
        Option<Vec<ssh_manager_core::ai::ResolvedBlock>>,
        crate::chat_content_extension::ChatContentError,
    > {
        Err(crate::chat_content_extension::ChatContentError(
            "gone".into(),
        ))
    }
}

/// Issue #564: when sealing fails, no provider request is made, no note
/// update is proposed and the function returns `false`.
#[tokio::test]
async fn test_issue_564_disconnect_suggestion_not_sent_when_sealing_fails() {
    let provider = MockAiProvider::new(vec![note_proposal("Neue Notiz"), AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let mut session = session_with_ai_provider(provider, MockSshTransport::default());
    session.set_chat_content_for_tests(std::sync::Arc::new(
        crate::chat_content_extension::ChatContentRegistry::new(vec![std::sync::Arc::new(GoneExt)]),
    ));
    {
        let mut ctx = session.ai.context.lock().await;
        ctx.history.push(command_result_message());
        ctx.history.push(ChatMessage {
            role: Role::User,
            content: MessageContent::Extension(ssh_manager_core::ai::ExtensionPart {
                extension: "files".into(),
                kind: "doc".into(),
                id: Uuid::new_v4().to_string(),
                label: "a.txt".into(),
                media: ssh_manager_core::ai::ExtensionMedia::Text,
                estimated_tokens: 1,
            }),
        });
    }
    let emitter = TestEmitter::default();
    let suggested = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        suggest_note_update_on_disconnect(
            &session,
            Uuid::new_v4(),
            &emitter,
            &profile_store_with_server(&session),
            &ConfirmationRegistry::new(),
            &CLOSE_WITH_SWITCH_ON,
        ),
    )
    .await
    .expect("disconnect must complete");
    assert!(contexts.lock().unwrap().is_empty(), "no provider request");
    assert!(emitter.events.lock().unwrap().is_empty(), "no proposal");
    assert!(!suggested);
}

/// Issue #564: for a plain session the request is unchanged (history plus
/// the completion instruction) and a planted secret is absent from it.
#[tokio::test]
async fn test_issue_564_disconnect_request_plain_session_and_secret_absent() {
    let provider = MockAiProvider::new(vec![AiEvent::Done]);
    let contexts = provider.received_contexts_handle();
    let session = session_with_ai_provider(provider, MockSshTransport::default());
    {
        let mut ctx = session.ai.context.lock().await;
        ctx.history.push(ChatMessage {
            role: Role::User,
            content: MessageContent::Text(format!("prüfe password={SECRET_0096} bitte")),
        });
        ctx.history.push(command_result_message());
    }
    suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &TestEmitter::default(),
        &profile_store_with_server(&session),
        &ConfirmationRegistry::new(),
        &CLOSE_WITH_SWITCH_ON,
    )
    .await;
    let sent = contexts.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    let history = &sent[0].history;
    assert_eq!(history.len(), 3, "user, command result, instruction");
    assert!(matches!(
        history[1].content,
        MessageContent::CommandResult { .. }
    ));
    let MessageContent::Text(first) = &history[0].content else {
        panic!("plain text expected");
    };
    assert!(first.starts_with("prüfe"));
    assert!(!format!("{history:?}").contains(SECRET_0096));
}

/// Issue #1709: a note-shrink suggestion is reported once while it waits
/// and ended once, whether approved, denied or left unanswered; the report
/// names the server, never the note.
async fn run_shrink_with_recorder(
    decision: Option<ActionUserDecision>,
) -> std::sync::Arc<crate::pending_request_notifier::RecordingPendingRequestNotifier> {
    use crate::pending_request_notifier::{
        PendingRequestNotifier, RecordingPendingRequestNotifier,
    };
    let provider =
        MockAiProvider::new(vec![AiEvent::TextDelta("Kurz.".to_string()), AiEvent::Done]);
    let redactor = DefaultOutputRedactor::new();
    let server_id = ServerId::new();
    let profile_store = crate::test_support::InMemoryProfileStore::new()
        .with_server(server_with_notes(server_id, "Geheime lange Notiz."));
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let recorder = std::sync::Arc::new(RecordingPendingRequestNotifier::default());
    let notifier: std::sync::Arc<dyn PendingRequestNotifier> = recorder.clone();
    let target = crate::orchestration::ProfileStoreNoteShrinkTarget {
        profile_store: &profile_store,
        server_id,
        provider_label: "Test-Provider".to_string(),
        model: "test-model".to_string(),
    };
    let budget = ai_providers::ProviderBudgetGuard::new();
    let flow = execute_note_shrink_request(
        Uuid::new_v4(),
        server_id,
        &provider,
        &budget,
        &redactor,
        &emitter,
        &target,
        &confirmations,
        Some(&notifier),
        PromptLanguage::En,
    );
    let responder = async {
        loop {
            let action_id = {
                let events = emitter.events.lock().unwrap();
                events.iter().find_map(|(name, payload)| {
                    (name == "note-update-suggested")
                        .then(|| payload["actionId"].as_str().unwrap().to_string())
                })
            };
            if let Some(action_id) = action_id {
                assert_eq!(recorder.pending().len(), 1, "reported while waiting");
                assert!(recorder.ended().is_empty());
                match decision {
                    Some(decision) => {
                        let action_id: ActionId = action_id.parse().unwrap();
                        confirmations.resolve(&action_id, decision).unwrap();
                    }
                    None => {
                        tokio::time::advance(
                            PENDING_ACTION_CONFIRM_TIMEOUT + std::time::Duration::from_secs(1),
                        )
                        .await;
                    }
                }
                break;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::join!(flow, responder);
    recorder
}

#[tokio::test(start_paused = true)]
async fn test_note_shrink_reports_pending_then_ended_once() {
    use crate::pending_request_notifier::PendingRequestKind;
    for decision in [
        Some(ActionUserDecision::Approve),
        Some(ActionUserDecision::Deny),
        None,
    ] {
        let recorder = run_shrink_with_recorder(decision.clone()).await;
        let pending = recorder.pending();
        assert_eq!(pending.len(), 1, "{decision:?}");
        assert_eq!(pending[0].kind, PendingRequestKind::NoteSuggestion);
        assert_eq!(recorder.ended(), vec![pending[0].id], "{decision:?}");
    }
}

/// Issue #1709: the note-update suggestion at the end of a session is
/// reported once and ended once.
#[tokio::test]
async fn test_note_update_suggestion_reports_pending_then_ended_once() {
    use crate::pending_request_notifier::{
        PendingRequestKind, PendingRequestNotifier, PendingRequestReporting,
        RecordingPendingRequestNotifier,
    };
    let recorder = std::sync::Arc::new(RecordingPendingRequestNotifier::default());
    let notifier: std::sync::Arc<dyn PendingRequestNotifier> = recorder.clone();
    let session = session_with_ai_provider(
        MockAiProvider::new(vec![
            AiEvent::ActionProposed(AiAction::ProposeNoteUpdate {
                target: NoteTargetSelector::CurrentServer,
                new_content: "Neuer Kontext".to_string(),
            }),
            AiEvent::Done,
        ]),
        MockSshTransport::default(),
    )
    .with_pending_request_reporting(Some(PendingRequestReporting::new(
        notifier,
        "web-01".to_string(),
    )));
    session
        .ai
        .context
        .lock()
        .await
        .history
        .push(command_result_message());
    let server = ServerBuilder::new()
        .id(session.server_id)
        .name("web-01")
        .host("web.example.invalid")
        .build();
    let profile_store = crate::test_support::InMemoryProfileStore::new().with_server(server);
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();

    let flow = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
        &CLOSE_WITH_SWITCH_ON,
    );
    let responder = async {
        loop {
            let action_id = {
                let events = emitter.events.lock().unwrap();
                events.iter().find_map(|(name, payload)| {
                    (name == "note-update-suggested")
                        .then(|| payload["actionId"].as_str().unwrap().to_string())
                })
            };
            if let Some(action_id) = action_id {
                assert_eq!(recorder.pending().len(), 1);
                assert!(recorder.ended().is_empty());
                let action_id: ActionId = action_id.parse().unwrap();
                confirmations
                    .resolve(&action_id, ActionUserDecision::Approve)
                    .unwrap();
                break;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::join!(flow, responder);

    let pending = recorder.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, PendingRequestKind::NoteSuggestion);
    assert_eq!(recorder.ended(), vec![pending[0].id]);
}

#[tokio::test]
async fn test_issue_107_dropping_the_note_shrink_wait_removes_the_registry_entry() {
    let provider = shrink_provider();
    let redactor = DefaultOutputRedactor::new();
    let server_id = ServerId::new();
    let profile_store = crate::test_support::InMemoryProfileStore::new()
        .with_server(server_with_notes(server_id, "Unveränderte Notiz."));
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let target = shrink_target(&profile_store, server_id);
    let budget = ai_providers::ProviderBudgetGuard::new();

    let flow = execute_note_shrink_request(
        Uuid::new_v4(),
        server_id,
        &provider,
        &budget,
        &redactor,
        &emitter,
        &target,
        &confirmations,
        None,
        PromptLanguage::De,
    );
    let action_id = tokio::time::timeout(ISSUE_107_TEST_TIMEOUT, async {
        tokio::select! {
            biased;
            () = flow => panic!("der Ablauf darf ohne Entscheidung nicht enden"),
            action_id = await_registered_suggestion(&emitter, &confirmations) => action_id,
        }
    })
    .await
    .expect("der Vorschlag muss innerhalb der Testgrenze registriert werden");

    assert!(
        !confirmations.contains(&action_id),
        "nach dem Fallenlassen des wartenden Futures darf kein Registry-Eintrag bleiben"
    );
    assert!(confirmations
        .resolve(&action_id, ActionUserDecision::Approve)
        .is_err());
    assert_eq!(
        profile_store.get_server(&server_id).await.unwrap().notes,
        "Unveränderte Notiz."
    );
}

/// Issue #2044: a note-update suggestion approved after two days is applied.
#[tokio::test(start_paused = true)]
async fn test_issue_2044_note_update_approved_after_two_days_is_applied() {
    let session = disconnect_session_with_note_proposal();
    let emitter = TestEmitter::default();
    let profile_store =
        InMemoryProfileStore::new().with_server(ServerBuilder::new().id(session.server_id).build());
    let confirmations = ConfirmationRegistry::new();

    let flow = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
        &CLOSE_WITH_SWITCH_ON,
    );
    let responder = async {
        let action_id = await_registered_suggestion(&emitter, &confirmations).await;
        tokio::time::advance(std::time::Duration::from_secs(2 * 24 * 3600)).await;
        tokio::task::yield_now().await;
        assert!(
            confirmations.contains(&action_id),
            "still pending after two days (the old 1 h limit would have expired it)"
        );
        confirmations
            .resolve(&action_id, ActionUserDecision::Approve)
            .expect("the suggestion is still open after two days");
    };
    tokio::join!(flow, responder);

    assert_eq!(profile_store.note_revisions.lock().unwrap().len(), 1);
    assert!(emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .all(|(name, _)| name != "note-update-expired"));
}

/// Issue #2044: left for three days, the suggestion expires.
#[tokio::test(start_paused = true)]
async fn test_issue_2044_note_update_left_for_three_days_expires() {
    let session = disconnect_session_with_note_proposal();
    let emitter = TestEmitter::default();
    let profile_store = profile_store_with_server(&session);
    let confirmations = ConfirmationRegistry::new();

    let flow = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
        &CLOSE_WITH_SWITCH_ON,
    );
    let advancer = async {
        let action_id = await_registered_suggestion(&emitter, &confirmations).await;
        tokio::time::advance(std::time::Duration::from_secs(3 * 24 * 3600 - 1)).await;
        tokio::task::yield_now().await;
        assert!(
            confirmations.contains(&action_id),
            "open just before 3 days"
        );
        tokio::time::advance(std::time::Duration::from_secs(2)).await;
        action_id
    };
    let (_, action_id) = tokio::join!(flow, advancer);

    assert!(profile_store.note_revisions.lock().unwrap().is_empty());
    assert_expired_event_emitted(&emitter, action_id);
}

/// Issue #2121: Abschluss-Instruktion trägt die Änderungsregeln, die
/// Kürzen-Instruktion (soll umschreiben) nur das Format, in beiden Sprachen.
#[test]
fn test_update_rules_in_disconnect_but_not_in_shrink_instruction() {
    use crate::system_prompt::{note_update_rules, NOTE_FORMAT_DE, NOTE_FORMAT_EN};
    for (lang, format, gone) in [
        (PromptLanguage::De, NOTE_FORMAT_DE, "in dieses Format um"),
        (
            PromptLanguage::En,
            NOTE_FORMAT_EN,
            "rewrite it into this format",
        ),
    ] {
        let rules = note_update_rules(lang);
        let disconnect = super::disconnect_completion_instruction(lang);
        let shrink = super::note_shrink_instruction(lang);
        assert!(disconnect.contains(rules));
        assert!(!disconnect.contains(gone));
        assert!(shrink.contains(format));
        assert!(!shrink.contains(rules));
        assert!(!shrink.contains(gone));
    }
}

/// Issue #2110: a note edited after the suggestion card was shown is not
/// overwritten when the user approves. The session of the suggestion is
/// closed, so the refusal goes to the app-wide notice, not to its chat.
#[tokio::test]
async fn test_disconnect_suggestion_for_an_edited_note_is_refused_in_the_notice() {
    let session = disconnect_session_with_note_proposal();
    let emitter = TestEmitter::default();
    let profile_store = profile_store_with_server(&session);
    let confirmations = ConfirmationRegistry::new();

    let flow = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
        &CLOSE_WITH_SWITCH_ON,
    );
    let user = async {
        let action_id = await_registered_suggestion(&emitter, &confirmations).await;
        let mut server = profile_store.get_server(&session.server_id).await.unwrap();
        server.notes = "edited while the card was open".to_string();
        profile_store.update_server(&server).await.unwrap();
        confirmations
            .resolve(&action_id, ActionUserDecision::Approve)
            .unwrap();
    };
    tokio::join!(flow, user);

    {
        let events = emitter.events.lock().unwrap();
        assert!(
            !events.iter().any(|(name, _)| name == "chat-error"),
            "{events:?}"
        );
        let failed: Vec<_> = events
            .iter()
            .filter(|(name, _)| name == "note-shrink-failed")
            .collect();
        assert_eq!(failed.len(), 1, "{events:?}");
        assert!(failed[0].1["message"].as_str().unwrap().contains("changed"));
        assert_eq!(failed[0].1["code"], "ACTION_BASE_CHANGED_NOTE");
    }
    assert!(profile_store.note_revisions.lock().unwrap().is_empty());
    let stored = profile_store.get_server(&session.server_id).await.unwrap();
    assert_eq!(stored.notes, "edited while the card was open");
}

/// Forwards to the wrapped store; the stored note of the server is replaced
/// right after the `edit_after`-th `get_server` returned, so that read (and
/// every one before it) still sees the old text.
struct EditsNoteAfterReads {
    inner: std::sync::Arc<InMemoryProfileStore>,
    reads: std::sync::atomic::AtomicUsize,
    edit_after: usize,
}

#[async_trait::async_trait]
impl ProfileStore for EditsNoteAfterReads {
    async fn get_server(&self, id: &ServerId) -> ProfileResult<Server> {
        let server = self.inner.get_server(id).await?;
        let read = self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if read == self.edit_after {
            let mut edited = server.clone();
            edited.notes = "edited right after the card text was read".to_string();
            self.inner.update_server(&edited).await?;
        }
        Ok(server)
    }
    async fn get_group(&self, id: &GroupId) -> ProfileResult<Group> {
        self.inner.get_group(id).await
    }
    async fn list_servers(&self) -> ProfileResult<Vec<Server>> {
        self.inner.list_servers().await
    }
    async fn list_groups(&self) -> ProfileResult<Vec<Group>> {
        self.inner.list_groups().await
    }
    async fn create_group(&self, group: &Group) -> ProfileResult<()> {
        self.inner.create_group(group).await
    }
    async fn update_group(&self, group: &Group) -> ProfileResult<()> {
        self.inner.update_group(group).await
    }
    async fn delete_group(&self, id: &GroupId) -> ProfileResult<()> {
        self.inner.delete_group(id).await
    }
    async fn create_server(&self, server: &Server) -> ProfileResult<()> {
        self.inner.create_server(server).await
    }
    async fn update_server(&self, server: &Server) -> ProfileResult<()> {
        self.inner.update_server(server).await
    }
    async fn delete_server(&self, id: &ServerId) -> ProfileResult<()> {
        self.inner.delete_server(id).await
    }
    async fn record_note_revision(&self, revision: &NoteRevision) -> ProfileResult<()> {
        self.inner.record_note_revision(revision).await
    }
    async fn list_note_revisions(&self, target: NoteTarget) -> ProfileResult<Vec<NoteRevision>> {
        self.inner.list_note_revisions(target).await
    }
}

/// Issue #2110: the base of the suggestion on disconnect is the text the card
/// was built from, not a second read. A note edited between that read and the
/// card is refused on approval; with a second read taken as the base, the
/// edited text would count as reviewed and be overwritten.
#[tokio::test]
async fn test_disconnect_base_is_the_card_text_not_a_later_read() {
    let session = disconnect_session_with_note_proposal();
    let emitter = TestEmitter::default();
    let inner = std::sync::Arc::new(profile_store_with_server(&session));
    let store = EditsNoteAfterReads {
        inner: inner.clone(),
        reads: std::sync::atomic::AtomicUsize::new(0),
        edit_after: EDIT_AFTER_CARD_TEXT_READ,
    };
    let confirmations = ConfirmationRegistry::new();
    let flow = suggest_note_update_on_disconnect(
        &session,
        Uuid::new_v4(),
        &emitter,
        &store,
        &confirmations,
        &CLOSE_WITH_SWITCH_ON,
    );
    let user = async {
        let action_id = await_registered_suggestion(&emitter, &confirmations).await;
        confirmations
            .resolve(&action_id, ActionUserDecision::Approve)
            .unwrap();
    };
    tokio::join!(flow, user);
    let events = emitter.events.lock().unwrap().clone();
    let suggested = events
        .iter()
        .find(|(name, _)| name == "note-update-suggested")
        .expect("suggested");
    assert_ne!(
        suggested.1["previousNoteContent"], "edited right after the card text was read",
        "the card shows the text read before the edit"
    );
    let failed: Vec<_> = events
        .iter()
        .filter(|(name, _)| name == "note-shrink-failed")
        .collect();
    assert_eq!(failed.len(), 1, "{events:?}");
    assert_eq!(failed[0].1["code"], "ACTION_BASE_CHANGED_NOTE");
    assert!(inner.note_revisions.lock().unwrap().is_empty());
    let stored = inner.get_server(&session.server_id).await.unwrap();
    assert_eq!(stored.notes, "edited right after the card text was read");
}

/// The `get_server` call that builds the card text (see
/// [`EditsNoteAfterReads`]).
const EDIT_AFTER_CARD_TEXT_READ: usize = 2;
